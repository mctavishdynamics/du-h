#!/bin/bash
# Restores the database volume from the encrypted backups. deploy/restore.sh
# runs it in the restore container; the private key comes on standard input
# and is kept in memory only. The optional argument is a time, such as
# "2027-01-31 14:00:00+00"; without it, everything that was backed up.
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
target="${1:-}"
data=/var/lib/postgresql/data
say() { echo "$*" >&2; }
umask 077
cat >/tmp/key
grep -q '^AGE-SECRET-KEY-1' /tmp/key || { say "give the private key of the backups on standard input"; exit 2; }
if pg_isready -q; then say "the database still runs; stop it first"; exit 2; fi

if [ -n "${BACKUP_REMOTE:-}" ] && ! ls /backups/base/*.age >/dev/null 2>&1; then
  say "copying the backups from $BACKUP_REMOTE"
  rclone copy "$BACKUP_REMOTE" /backups
fi
limit=99999999T999999Z
[ -z "$target" ] || limit="$(date -u -d "$target" +%Y%m%dT%H%M%SZ)"
base=
for f in /backups/base/*.age; do
  [ -f "$f" ] || continue
  n="$(basename "$f")"
  if [[ ! "${n%%_*}" > "$limit" ]]; then base="$f"; fi
done
[ -n "$base" ] || { say "no base backup is old enough"; exit 1; }

# The key has to open the backup before anything is touched.
age -d -i /tmp/key "$base" | zstd -dq | tar -t >/dev/null
if [ -n "$(ls -A "$data")" ]; then
  old="/before-restore/$(date -u +%Y%m%dT%H%M%SZ)"
  say "keeping the present database in the volume before-restore, $(basename "$old")"
  cp -a "$data" "$old"
  sync
  find "$data" -mindepth 1 -delete
fi
say "restoring $(basename "$base")"
age -d -i /tmp/key "$base" | zstd -dq | tar -x -C "$data"
chmod 700 "$data"
touch "$data/recovery.signal"
options=(-c "listen_addresses=" -c "unix_socket_directories=/tmp" -c "archive_mode=off"
  -c "restore_command=/usr/local/bin/restore.sh log %f %p" -c "recovery_target_action=promote")
[ -z "$target" ] || options+=(-c "recovery_target_time=$target")
postgres -D "$data" "${options[@]}" >/tmp/log 2>&1 &
server=$!
until [ "$(psql -h /tmp -U drive -d drive -XAtqc 'SELECT pg_is_in_recovery()' 2>/dev/null)" = f ]; do
  if ! kill -0 "$server" 2>/dev/null; then tail -20 /tmp/log >&2; exit 1; fi
  sleep 0.5
done
# The backup may be older than the present password file.
if [ -f /run/secrets/database-password ]; then
  printf "ALTER USER drive PASSWORD '%s';" "$(cat /run/secrets/database-password)" | psql -h /tmp -U drive -d drive -Xq
fi
psql -h /tmp -U drive -d drive -XAtq -c CHECKPOINT
kill -INT "$server"
wait "$server" || true
# The restored database begins a new chain of backups.
find /wal -type f -delete
rm -f /backups/last-base
say "restored; $(grep -o 'last completed transaction was at log time.*' /tmp/log | tail -1)"
