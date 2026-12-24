#!/bin/bash
# Restores the database volume from the encrypted backups. deploy/restore.sh
# runs it in the restore container; the private key comes on standard input
# and is kept in memory only.
#
#   restore.sh [time]         everything that was backed up, or the state at a
#                             time, such as "2027-01-31 14:00:00+00"
#   restore.sh check [time]   says what that would restore, and changes nothing
#   restore.sh state          whether a restore stopped in the middle
#   restore.sh back <name>    puts a database of /before-restore back; "newest"
#                             is the one that was replaced last
#   restore.sh kept           lists them
#   restore.sh forget         deletes them, and the backups that a restore set
#                             aside
#   restore.sh id [time]      writes the backup of Pocket ID as a tar archive
#                             to standard output, for id.sh
set -euo pipefail
if [ "${1:-}" = log ]; then # log <name> <path>: the restore_command
  # The restore test names its own key and folder, and takes only what left.
  sealed="${RESTORE_FROM:-/backups}/wal/$2.zst.age"
  if [ -f "$sealed" ]; then age -d -i "${RESTORE_KEY:-/tmp/key}" "$sealed" | zstd -dq >"$3"
  elif [ -n "${RESTORE_FROM:-}" ]; then exit 1
  # What arrived last on this server and was not encrypted yet.
  elif [ -f "/wal/$2" ]; then cp "/wal/$2" "$3"
  elif [ -f "/wal/$2.partial" ]; then cp "/wal/$2.partial" "$3"
  else exit 1; fi
  exit
fi
data=/var/lib/postgresql/data
# known <name> <path>: the restore_command for a database that is put back. It
# gives no log. It only says which timelines the backups have already, so that
# the database takes a new one. What the database has itself comes from there.
if [ "${1:-}" = known ]; then
  [[ "$2" == *.history && ! -e "$data/pg_wal/$2" && -e "/backups/wal/$2.zst.age" ]] || exit 1
  : >"$3"
  exit
fi
remote="${BACKUP_REMOTE:-}"
fetched=/backups/fetched
# In the database folder from the first change until the restore is whole. It
# holds the name of the replaced database in /before-restore, if there was one.
unfinished="$data/restore-unfinished"
now="$(date -u +%Y%m%dT%H%M%SZ)"
say() { echo "$*" >&2; }
umask 077

stopped() {
  if pg_isready -q; then say "the database still runs; stop it first"; exit 2; fi
}

# There is room to keep the present database beside the restored one.
room() {
  local need free
  [ -n "$(ls -A "$data")" ] && [ ! -e "$unfinished" ] || return 0
  # Files of a running database come and go.
  need="$(du -sk "$data" 2>/dev/null | cut -f1 || true)"
  free="$(df -Pk /before-restore | awk 'NR == 2 { print $4 }')"
  [ "$free" -gt $((need + need / 10 + 65536)) ] || {
    say "the present database is kept, which needs $((need / 1024)) MB, and the disk has only $((free / 1024)) MB free."
    say "Make room first; restore.sh --kept lists the databases of earlier restores, --forget deletes them."
    exit 2
  }
}

# Empties the database folder. What was in it is kept, except the rest of a
# restore that did not finish.
clear_data() {
  local kept=
  if [ -e "$unfinished" ]; then
    kept="$(cat "$unfinished")"
  elif [ -n "$(ls -A "$data")" ]; then
    room
    kept="$now"
    say "keeping the present database in the volume before-restore, $kept"
    rm -rf /before-restore/*.part
    cp -a "$data" "/before-restore/$kept.part"
    sync
    mv "/before-restore/$kept.part" "/before-restore/$kept"
  fi
  echo "$kept" >"$unfinished"
  sync "$unfinished"
  find "$data" -mindepth 1 ! -path "$unfinished" -delete
}

# The backups on this server, which belong to another database, make room.
set_aside() {
  local f
  for f in base wal cluster last-base last-round; do
    if [ -e "/backups/$f" ]; then
      mkdir -p "/backups/other-$1"
      mv "/backups/$f" "/backups/other-$1/"
    fi
  done
}

# finish <option>...: starts the database in its folder until it is whole, on
# a timeline of its own, and stops it again.
finish() {
  local server
  chmod 700 "$data"
  touch "$data/recovery.signal"
  postgres -D "$data" -c listen_addresses= -c unix_socket_directories=/tmp -c archive_mode=off \
    -c recovery_target_action=promote "$@" >/tmp/log 2>&1 &
  server=$!
  until [ "$(psql -h /tmp -U drive -d drive -XAtqc 'SELECT pg_is_in_recovery()' 2>/dev/null)" = f ]; do
    if ! kill -0 "$server" 2>/dev/null; then tail -20 /tmp/log >&2; exit 1; fi
    sleep 0.5
  done
  # The database may be older than the present password file.
  if [ -f /run/secrets/database-password ]; then
    printf "ALTER USER drive PASSWORD '%s';" "$(cat /run/secrets/database-password)" | psql -h /tmp -U drive -d drive -Xq -v ON_ERROR_STOP=1
  fi
  # The place in the log up to which the backups of this database had come lies
  # before its new timeline. Its history may not lead there, and then nothing
  # would arrive any more. That place also told whose the backups are where
  # they have no mark, so they get the mark first.
  if [ "$(psql -h /tmp -U drive -d drive -XAtqc "SELECT count(*) FROM pg_replication_slots WHERE slot_name = 'backup'")" = 1 ]; then
    if [ -d /backups/base ] && [ ! -s /backups/cluster ]; then
      psql -h /tmp -U drive -d drive -XAtqc "SELECT system_identifier FROM pg_control_system()" >/backups/cluster
    fi
    psql -h /tmp -U drive -d drive -XAtqc "SELECT pg_drop_replication_slot('backup')" >/dev/null
  fi
  psql -h /tmp -U drive -d drive -XAtq -c CHECKPOINT
  kill -INT "$server"
  wait "$server" || true
  # It begins a new chain of backups, beside the old one.
  find /wal -type f -delete
  rm -f /backups/last-base
}

case "${1:-}" in
  state)
    if [ -e "$unfinished" ]; then echo "unfinished $(cat "$unfinished")"; else echo whole; fi
    exit ;;
  kept)
    cd /before-restore
    for d in */; do
      [ -f "$d/PG_VERSION" ] || continue
      echo "${d%/}  $(du -sh "$d" | cut -f1)"
    done
    exit ;;
  forget)
    # A restore that did not finish still needs its copy.
    [ ! -e "$unfinished" ] || { say "a restore stopped in the middle; finish it or go back first"; exit 2; }
    found=
    for d in /before-restore/* /backups/other-*; do
      [ -e "$d" ] || continue
      found=yes
      echo "deleting $(basename "$d"), $(du -sh "$d" | cut -f1)"
      rm -rf "$d"
    done
    [ -n "$found" ] || echo "nothing is kept"
    exit ;;
  back)
    name="${2:-}"
    if [ "$name" = newest ]; then
      name="$(find /before-restore -mindepth 2 -maxdepth 2 -name PG_VERSION | cut -d/ -f3 | grep -xE '[0-9TZ]+' | sort | tail -1 || true)"
    fi
    [[ "$name" =~ ^[0-9TZ]+$ && -f "/before-restore/$name/PG_VERSION" ]] || {
      say "no such database; there are: $(ls /before-restore | xargs)"
      exit 2
    }
    stopped
    clear_data
    cp -a "/before-restore/$name/." "$data/"
    if [ -d "/backups/other-$name" ]; then
      set_aside "$now"
      mv "/backups/other-$name"/* /backups/
      rmdir "/backups/other-$name"
    fi
    # On its old timeline, the backups of the database that it replaces would
    # look like its future, and a later restore would follow them.
    finish -c recovery_target_timeline=current -c "restore_command=/usr/local/bin/restore.sh known %f %p"
    sync
    rm "$unfinished"
    # It runs now. What it replaced is kept in its place.
    rm -rf "/before-restore/$name"
    say "the database that was replaced at $name is back"
    exit ;;
esac
check= id=
case "${1:-}" in
  check) check=yes; shift ;;
  id) id=yes; shift ;;
esac
target="${1:-}"
cat >/tmp/key
grep -q '^AGE-SECRET-KEY-1' /tmp/key || { say "give the private key of the backups on standard input"; exit 2; }
limit=99999999T999999Z
[ -z "$target" ] || limit="$(date -u -d "$target" +%Y%m%dT%H%M%SZ)"
[ -n "$check$id" ] || stopped

# listing <folder>: as in backup.sh.
listing() {
  local code=0
  rclone lsf --files-only "$remote/$1" 2>/dev/null || code=$?
  [ $code = 0 ] || [ $code = 3 ]
}
# newest <names>: the last backup that is not after the wanted time.
newest() {
  local n time found=
  while read -r n; do
    time="${n%%_*}" time="${time%%.*}"
    if [[ "$n" == *.tar.zst.age && ! "$time" > "$limit" ]]; then found="$n"; fi
  done < <(sort <<<"$1")
  echo "$found"
}

if [ -n "$id" ]; then
  # The second place counts here too, when it has any.
  place="this server"
  names="$(ls /id-backups 2>/dev/null || true)"
  if [ -n "$remote" ]; then
    there="$(listing id)" || { say "$remote does not answer"; exit 1; }
    if [ -n "$there" ]; then names="$there" place="$remote"; fi
  fi
  name="$(newest "$names")"
  [ -n "$name" ] || { say "no backup of Pocket ID is old enough"; exit 1; }
  say "the backup of Pocket ID ${name%%.*} (UTC), from $place"
  if [ "$place" = "$remote" ]; then rclone cat --quiet "$remote/id/$name"; else cat "/id-backups/$name"; fi |
    age -d -i /tmp/key | zstd -dq
  exit
fi

# The second place counts. A new server may have made backups of its own, of
# a database that is still empty, before somebody restores the lost one.
here="$(ls /backups/base 2>/dev/null | grep '\.age$' || true)"
there= same=yes
if [ -n "$remote" ]; then
  there="$(listing base | grep '\.age$')" || {
    listing base >/dev/null || {
      say "$remote does not answer; to use only the backups on this server, put BACKUP_REMOTE= before this command"
      exit 1
    }
  }
fi
if [ -n "$there" ]; then
  mine="$(cat /backups/cluster 2>/dev/null || true)"
  theirs=
  if listing "" | grep -qx cluster; then theirs="$(rclone cat --quiet "$remote/cluster")"; fi
  if [ -n "$mine" ] && [ -n "$theirs" ]; then [ "$mine" = "$theirs" ] || same=
  else grep -qxFf <(echo "${here:-none}") <<<"$there" || same=; fi
fi
if [ -n "$same" ]; then name="$(newest "$here"$'\n'"$there")"; else name="$(newest "$there")"; fi
[ -n "$name" ] || { say "no base backup is old enough"; exit 1; }
if [ -n "$same" ] && grep -qxF "$name" <<<"$here"; then
  place="this server" size="$(stat -c %s "/backups/base/$name")"
  beginning() { head -c 1000000 "/backups/base/$name"; }
else
  place="$remote" size="$(rclone lsf --format s "$remote/base/$name")"
  beginning() { rclone cat --quiet --head 1000000 "$remote/base/$name"; }
fi
t="${name%%_*}"
say "the base backup of ${t:0:4}-${t:4:2}-${t:6:2} ${t:9:2}:${t:11:2}:${t:13:2} UTC, $size bytes, from $place, and the changes after it"
if [ -z "$same" ] && [ -n "$here" ]; then
  say "the backups on this server belong to another database; they are kept in the volume of the backups, other-..."
fi
# The beginning is enough to see whether the key fits.
if [ "$( (beginning | age -d -i /tmp/key 2>/dev/null || true) | wc -c)" = 0 ]; then
  say "the key does not open this backup"
  exit 2
fi
[ -z "$check" ] || { room; exit 0; }

# Until all of the backup is here and opens, nothing is touched.
from=/backups
trap 'rm -rf "$fetched"' EXIT
rm -rf "$fetched"
if [ -n "$there" ]; then
  [ -n "$same" ] || from="$fetched"
  say "copying the backups from $remote"
  mkdir -p "$from/base" "$from/wal"
  rclone copy --quiet --ignore-existing --exclude '*.part' "$remote/base" "$from/base"
  if [ -n "$(listing wal)" ]; then
    rclone copy --quiet --ignore-existing --exclude '*.part' "$remote/wal" "$from/wal"
  fi
fi
age -d -i /tmp/key "$from/base/$name" | zstd -dq | tar -t >/dev/null

clear_data
if [ -z "$same" ]; then
  set_aside "$now"
  mv "$fetched/base" "$fetched/wal" /backups/
  # The log that arrived from the other database.
  if [ -n "$(ls -A /wal)" ]; then
    mkdir "/before-restore/$now-log"
    cp -a /wal/. "/before-restore/$now-log/"
    find /wal -type f -delete
  fi
fi
base="/backups/base/$name"
say "restoring $name"
age -d -i /tmp/key "$base" | zstd -dq | tar -x -C "$data"
# The newest timeline that continues the one of this backup. Others belong to
# databases that were given up.
own="${name##*_}" own="${own:0:8}" timeline=$((16#$own))
while read -r f; do
  t="${f%%.*}"
  [[ "$t" > "$own" ]] || break
  if age -d -i /tmp/key "/backups/wal/$f" | zstd -dq | awk '{ print $1 }' | grep -qx "$((16#$own))"; then
    timeline=$((16#$t))
    break
  fi
done < <(find /backups/wal -name '*.history.zst.age' -printf '%f\n' | sort -r)
options=(-c "restore_command=/usr/local/bin/restore.sh log %f %p" -c "recovery_target_timeline=$timeline")
[ -z "$target" ] || options+=(-c "recovery_target_time=$target")
finish "${options[@]}"
pg_controldata "$data" | sed -n 's/^Database system identifier: *//p' >/backups/cluster
sync
rm "$unfinished"
say "restored; $(grep -o 'last completed transaction was at log time.*' /tmp/log | tail -1)"
