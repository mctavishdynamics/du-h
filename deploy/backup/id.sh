#!/bin/bash
# Backs up Pocket ID, the sign-in of deploy/shared, beside the database: its
# users, passkeys, clients and keys. It runs as the user of Pocket ID, which
# alone can read that folder, and only writes encrypted files. The container
# `backup` copies them to the second place.
#
#   /id            the data of Pocket ID
#   /id-backups    <time>.tar.zst.age, one each day
#
#   id.sh run        makes them
#   id.sh healthy    whether the last one is from today
#   id.sh put        replaces /id with the tar archive on standard input
set -euo pipefail
every="${BACKUP_EVERY_SECONDS:-86400}" keep="${BACKUP_KEEP:-7}"
recipient="${BACKUP_RECIPIENT:-}"
to=/id-backups
say() { echo "$(date -u +%FT%TZ) $*" >&2; }

# A whole copy of a database that is in use, and of everything else.
make() {
  local f name
  # Not local: the trap runs outside of this function.
  copy="$(mktemp -d)"
  trap 'rm -rf "$copy"' EXIT
  for f in /id/*.db; do
    sqlite3 "file:$f?mode=ro" ".timeout 20000" ".backup '$copy/$(basename "$f")'"
    [ "$(sqlite3 "$copy/$(basename "$f")" 'PRAGMA integrity_check')" = ok ]
  done
  # A new, empty sign-in must not become the newest backup of the lost one.
  if [ "$(sqlite3 "$copy/pocket-id.db" 'SELECT count(*) FROM users')" = 0 ]; then
    say "Pocket ID has no user yet, so there is nothing to keep"
    exit 4
  fi
  name="$to/$(date -u +%Y%m%dT%H%M%SZ).tar.zst.age"
  {
    tar -C /id --exclude './*.db' --exclude './*.db-*' --exclude './before-*' -cf - . | tar -C "$copy" -xf -
    tar -C "$copy" -cf - .
  } | zstd -q -T1 | age -r "$recipient" >"$name.part"
  sync "$name.part"
  mv "$name.part" "$name"
  say "backup of Pocket ID $(basename "$name"), $(stat -c %s "$name") bytes"
  find "$to" -name '*.age' | sort -r | tail -n +$((keep + 1)) | xargs -r rm
}

case "${1:-run}" in
  run)
    if [[ "$recipient" != age1* ]]; then
      rm -f "$to/last"
      say "BACKUPS ARE OFF: set BACKUP_RECIPIENT in .env, as README.md says"
      exec sleep infinity
    fi
    trap 'exit 0' TERM INT
    rm -f "$to"/*.part
    while true; do
      pause=60
      if [ ! -f "$to/last" ] || [ $(($(date +%s) - $(stat -c %Y "$to/last"))) -ge "$every" ]; then
        code=0
        "$0" make || code=$?
        case $code in
          0) touch "$to/last" ;;
          4) pause="${BACKUP_LOG_SECONDS:-600}" ;;
          *) say "no backup of Pocket ID; the next try is soon"; pause=15 ;;
        esac
      fi
      sleep "$pause" &
      wait $! || true
    done ;;
  make) make ;;
  healthy) [ $(($(date +%s) - $(stat -c %Y "$to/last"))) -lt $((every + every / 4 + 60)) ] ;;
  put)
    new="$(mktemp -d)"
    trap 'rm -rf "$new"' EXIT
    # Whole and readable before anything changes.
    tar -C "$new" -xf -
    [ "$(sqlite3 "$new/pocket-id.db" 'PRAGMA integrity_check')" = ok ]
    old=
    if [ -e /id/pocket-id.db ]; then
      old="/id/before-$(date -u +%Y%m%dT%H%M%SZ)"
      mkdir "$old"
      find /id -mindepth 1 -maxdepth 1 ! -name 'before-*' -exec mv -t "$old" {} +
    fi
    cp -a "$new/." /id/
    sync
    say "Pocket ID is back, with $(sqlite3 "$new/pocket-id.db" 'SELECT count(*) FROM users') users${old:+; the data from before is in its volume, $(basename "$old")}" ;;
  *) exec "$@" ;;
esac
