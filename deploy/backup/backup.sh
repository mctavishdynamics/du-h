#!/bin/bash
# Backs up PostgreSQL without a stop: a base backup every day and the
# write-ahead log all the time, each compressed and encrypted for a key
# whose private half is not on this server.
#
#   /wal            the log as it arrives, on this server only
#   /backups/base   <time>_<first log file it needs>.tar.zst.age
#   /backups/wal    <log file>.zst.age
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

say() { echo "$(date -u +%FT%TZ) $*"; }
sql() { psql -XAtq -v ON_ERROR_STOP=1 -c "$1"; }

# finish <file>: the file is there under its name only when it is whole.
finish() {
  sync "$1.part"
  mv "$1.part" "$1"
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
    zstd -q -T1 <"$f" | age -r "$recipient" >"$to.part"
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
  pg_basebackup -D - -Ft -X fetch -c fast | zstd -q -T1 | age -r "$recipient" >"$name.part"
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

round() {
  if due; then base_backup; prune; fi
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
