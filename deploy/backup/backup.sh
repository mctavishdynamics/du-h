#!/bin/bash
# Backs up PostgreSQL without a stop: a base backup every day and the
# write-ahead log all the time, each compressed and encrypted for a key
# whose private half is not on this server.
#
#   /wal            the log as it arrives, on this server only
#   /backups/base   <time>_<first log file it needs>.tar.zst.age
#   /backups/wal    <log file>.zst.age
#
# After each base backup it restores that backup into a throwaway database
# and reads all of it. For this the files of the new backup are encrypted for
# a second key too, which is made just before, stays in memory and is gone
# after the test. The service tells the owner when no test passes.
#
# BACKUP_REMOTE, an rclone path such as "remote:bucket/drive", gets a copy.
set -euo pipefail
base=/backups/base wal=/backups/wal
every="${BACKUP_EVERY_SECONDS:-86400}"   # between two base backups
switch="${BACKUP_LOG_SECONDS:-300}"      # the most that a lost server costs
keep="${BACKUP_KEEP:-7}"                 # base backups
recipient="${BACKUP_RECIPIENT:-}"
remote="${BACKUP_REMOTE:-}"
export PGUSER=drive PGDATABASE=drive
receiver=

# The key of the running test, on a file system in memory.
key=/dev/shm/restore-test-key
scratch="${BACKUP_SCRATCH:-/var/tmp/restore-test}"
tries="${BACKUP_TEST_TRIES:-3}" pause_between="${BACKUP_TEST_PAUSE:-60}"

say() { echo "$(date -u +%FT%TZ) $*"; }
sql() { psql -XAtq -v ON_ERROR_STOP=1 -c "$1"; }

# finish <file>: the file is there under its name only when it is whole.
finish() {
  sync "$1.part"
  mv "$1.part" "$1"
}

# Encrypts for the owner, and for the test while one runs.
encrypt() {
  local also=()
  [ ! -f "$key" ] || also=(-r "$(age-keygen -y "$key")")
  age -r "$recipient" "${also[@]}"
}

copy_out() {
  [ -z "$remote" ] || rclone copy --quiet --exclude '*.part' /backups "$remote"
}

# The slot makes the server keep the log that has not arrived here yet.
prepare() {
  # The server drops a slot that fell too far behind. The chain of the log
  # is broken then, and a new base backup starts another one.
  if [ "$(sql "SELECT count(*) FROM pg_replication_slots WHERE slot_name = 'backup' AND wal_status = 'lost'")" = 1 ]; then
    say "the log has a gap; a new base backup follows"
    sql "SELECT pg_drop_replication_slot('backup')" >/dev/null
    find /wal -type f -delete
    rm -f /backups/last-base
  fi
  pg_receivewal -D /wal --slot=backup --create-slot --if-not-exists
}

# Encrypts every finished file of the log and then removes it here.
seal_log() {
  local f to
  for f in /wal/*; do
    case "$f" in *.partial | *.tmp | '/wal/*') continue ;; esac
    to="$wal/$(basename "$f").zst.age"
    zstd -q -T1 <"$f" | encrypt >"$to.part"
    finish "$to"
    rm "$f"
  done
}

timeline() { sql "SELECT substr(pg_walfile_name(pg_current_wal_lsn()), 1, 8)"; }

base_backup() {
  local first name
  # Read before the backup starts, so it never names a file too late.
  first="$(sql "SELECT pg_walfile_name(pg_current_wal_lsn())")"
  name="$base/$(date -u +%Y%m%dT%H%M%SZ)_$first.tar.zst.age"
  pg_basebackup -D - -Ft -X fetch -c fast | zstd -q -T1 | encrypt >"$name.part"
  finish "$name"
  echo "${first:0:8}" >/backups/last-base
  say "base backup $(basename "$name"), $(stat -c %s "$name") bytes"
}

due() {
  [ -f /backups/last-base ] || return 0
  # A restored database is on a new timeline and starts a new chain.
  [ "$(cat /backups/last-base)" = "$(timeline)" ] || return 0
  [ $(($(date +%s) - $(stat -c %Y /backups/last-base))) -ge "$every" ]
}

drop() {
  rm "$1"
  [ -z "$remote" ] || rclone deletefile --quiet "$remote/${1#/backups/}" || true
}

# Old base backups go, and the log that only they needed.
prune() {
  local old oldest f n
  mapfile -t old < <(find "$base" -name '*.age' | sort -r | tail -n +$((keep + 1)))
  [ ${#old[@]} -gt 0 ] || return 0
  for f in "${old[@]}"; do drop "$f"; done
  oldest="$(find "$base" -name '*.age' | sort | head -1)"
  oldest="${oldest##*_}" oldest="${oldest%%.*}"
  for f in "$wal"/*.age; do
    n="$(basename "$f" .zst.age)"
    # The position in the log, without the timeline; histories stay.
    if [[ "$n" =~ ^[0-9A-F]{24}$ && "${n:8}" < "${oldest:8}" ]]; then drop "$f"; fi
  done
}

# -- the restore test -----------------------------------------------------------

clear_scratch() {
  [ ! -f "$scratch/data/postmaster.pid" ] || pg_ctl -D "$scratch/data" -m immediate -t 20 stop >/dev/null 2>&1 || true
  rm -rf "$scratch"
}

end_test() {
  rm -f "$key"
  clear_scratch
}

# restore_test <base backup> <mark>: restores as an owner would, from the
# remote copy where there is one, and prints why it fails.
restore_test() {
  local name first from=/backups f n server
  name="$(basename "$1")" first="${1##*_}" first="${first%%.*}"
  clear_scratch
  mkdir -p -m 700 "$scratch/data"
  if [ -n "$remote" ]; then
    from="$scratch/from"
    mkdir -p "$from/base" "$from/wal"
    rclone copyto --quiet "$remote/base/$name" "$from/base/$name" || { echo "the backup cannot be fetched from its second place"; return 1; }
    for f in /backups/wal/*.age; do
      n="$(basename "$f")"
      [[ "$n" < "$first" ]] || echo "$n"
    done >"$scratch/list"
    rclone copy --quiet --files-from "$scratch/list" "$remote/wal" "$from/wal" || { echo "the log cannot be fetched from its second place"; return 1; }
  fi
  age -d -i "$key" "$from/base/$name" | zstd -dq | tar -x -C "$scratch/data" || { echo "the base backup does not open"; return 1; }
  touch "$scratch/data/recovery.signal"
  # Its own socket, no network, and little memory beside the live one.
  RESTORE_KEY="$key" RESTORE_FROM="$from" postgres -D "$scratch/data" -c listen_addresses= -c unix_socket_directories="$scratch" \
    -c archive_mode=off -c shared_buffers=32MB -c restore_command='/usr/local/bin/restore.sh log %f %p' \
    -c recovery_target_action=promote >"$scratch/log" 2>&1 &
  server=$!
  until [ "$(psql -h "$scratch" -XAtqc 'SELECT pg_is_in_recovery()' 2>/dev/null)" = f ]; do
    kill -0 "$server" 2>/dev/null || { echo "the restored database does not start"; tail -5 "$scratch/log" >&2; return 1; }
    sleep 0.5
  done
  # Reads every row of every table.
  pg_dump -h "$scratch" -Fc -Z0 >/dev/null || { echo "the restored database cannot be read"; return 1; }
  [ "$(psql -h "$scratch" -XAtqc "SELECT count(*) FROM backup_tests WHERE mark = '$2'")" = 1 ] || { echo "changes after the base backup are missing"; return 1; }
}

# Marks the database after the base backup, so that the log must play too.
# The backup itself goes on whatever the test finds.
test_backup() {
  local newest mark why= i
  newest="$(find "$base" -name '*.age' | sort | tail -1)"
  mark="$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')"
  sql "CREATE TABLE IF NOT EXISTS backup_tests (mark TEXT PRIMARY KEY, started_at TIMESTAMPTZ NOT NULL DEFAULT now(), finished_at TIMESTAMPTZ, problem TEXT)" 2>/dev/null
  sql "INSERT INTO backup_tests (mark) VALUES ('$mark')"
  sql "SELECT pg_switch_wal()" >/dev/null
  sleep 2
  seal_log
  for i in $(seq "$tries"); do
    if copy_out && why="$(restore_test "$newest" "$mark")"; then why=; break; fi
    why="${why:-the backup cannot be copied to its second place}"
    say "restore test $i of $(basename "$newest"): $why"
    clear_scratch
    [ "$i" = "$tries" ] || sleep "$pause_between"
  done
  sql "UPDATE backup_tests SET finished_at = now(), problem = nullif('$why', '') WHERE mark = '$mark'"
  sql "DELETE FROM backup_tests WHERE started_at < now() - interval '30 days'"
  [ -n "$why" ] || say "restore test of $(basename "$newest") passed"
}

round() {
  if due; then
    trap end_test EXIT
    end_test
    (umask 077; age-keygen -o "$key" 2>/dev/null)
    base_backup
    test_backup || say "the restore test did not run to its end"
    end_test
    prune
  fi
  # Ends the current log file, if anything is in it.
  sql "SELECT pg_switch_wal()" >/dev/null
  sleep 2
  seal_log
  copy_out
}

case "${1:-run}" in
  run)
    if [[ "$recipient" != age1* ]]; then
      say "BACKUPS ARE OFF: set BACKUP_RECIPIENT in deploy/.env, as deploy/README.md says"
      exec sleep infinity
    fi
    mkdir -p "$base" "$wal"
    find /backups -name '*.part' -delete
    # What a restore test left when the container stopped in the middle.
    rm -rf "$key" "$scratch"
    trap 'kill $receiver 2>/dev/null || true; exit 0' TERM INT
    until pg_isready -q; do sleep 1; done
    # Each round is a process of its own, which ends at its first error.
    while true; do
      pause=15
      if [ -z "$receiver" ] || ! kill -0 "$receiver" 2>/dev/null; then
        receiver=
        if "$0" prepare; then
          pg_receivewal -D /wal --slot=backup --no-loop --status-interval=5 &
          receiver=$!
          sleep 1
        fi
      fi
      if [ -n "$receiver" ] && "$0" round && kill -0 "$receiver" 2>/dev/null; then
        touch /backups/last-round
        pause="$switch"
      else
        say "this round failed; the next one is soon"
      fi
      sleep "$pause" &
      wait $! || true
    done ;;
  prepare) prepare ;;
  round) round ;;
  healthy)
    [ $(($(date +%s) - $(stat -c %Y /backups/last-round))) -lt $((switch * 3 + 60)) ]
    [ $(($(date +%s) - $(stat -c %Y /backups/last-base))) -lt $((every + every / 4 + 60)) ] ;;
  *) exec "$@" ;;
esac
