#!/bin/sh
# Restores PostgreSQL from the encrypted backups and starts the drive again.
# The present database is kept in the volume before-restore.
#
#   deploy/restore.sh drive-backup.key ["2027-01-31 14:00:00+00"]
#   deploy/restore.sh --undo                   # back to the database that the
#                                              # last restore replaced
#   deploy/restore.sh back 20270131T140000Z    # to an earlier one
#   deploy/restore.sh --kept                   # lists them
#   deploy/restore.sh --forget                 # deletes them for good
#   deploy/restore.sh --id drive-backup.key ["2027-01-31 14:00:00+00"]
#                                              # Pocket ID of deploy/shared
#
# "-" reads the key from standard input, so that it never has to be stored
# on the server:  ssh server drive/deploy/restore.sh - < drive-backup.key
#
# Nothing stops before the key has opened the backup. A restore that fails
# before it changed anything leaves the drive running as before.
set -eu
# A connection that ends does not stop a restore in the middle.
trap '' HUP PIPE
usage="usage: restore.sh [--id] <private key file | -> [time], or restore.sh --undo | back <name> | --kept | --forget"
id=
if [ "${1:-}" = --id ]; then id=yes; shift; fi
key="${1:?$usage}"
shift
secret=
case "$key" in
  --undo) [ $# = 0 ] && [ -z "$id" ] || { echo "$usage" >&2; exit 2; }; key=back; set -- newest ;;
  --kept | --forget) [ $# = 0 ] && [ -z "$id" ] || { echo "$usage" >&2; exit 2; } ;;
  -?*) echo "$usage" >&2; exit 2 ;;
  back) [ $# = 1 ] && [ -z "$id" ] || { echo "$usage" >&2; exit 2; } ;;
  -) secret="$(cat)" ;;
  *) secret="$(cat "$key")" ;;
esac
cd "$(dirname "$0")"
container="drive-restore-$$"
restore() {
  printf '%s\n' "$secret" | docker compose --profile restore run --rm -T --name "$container" restore "$@"
}
# No update and no other restore at the same time. The lock goes with this
# script and what it starts.
exec 9>.update.lock
flock -n 9 || { echo "an update or another restore is running; wait for its end" >&2; exit 1; }
# An older setup.sh kept this from the container, which has its own user.
if [ -f secrets/database-password ]; then chmod 644 secrets/database-password; fi
# Built first, so that nothing stops for a build that fails. deploy/shared
# brings its images along and builds nothing.
if [ -d backup ]; then docker compose --profile restore build -q backup; fi
case "$key" in --kept | --forget) restore "${key#--}" </dev/null; exit ;; esac
if [ -n "$id" ]; then
  ran="$(docker compose ps --services --status running | grep -x duh-id || true)"
  # Nothing of the old data goes before the whole archive has arrived.
  trap '[ -z "$ran" ] || docker compose up -d --no-recreate duh-id' EXIT
  [ -z "$ran" ] || docker compose stop duh-id
  restore id "$@" | docker compose --profile restore run --rm -T restore-id
  exit
fi
if [ "$key" != back ]; then restore check "$@"; fi

parts="$(docker compose config --services | grep -E '^(duh-)?(service|backup|database)$')"
ran="$(docker compose ps --services --status running)"
failed() {
  trap - EXIT
  docker rm -f "$container" >/dev/null 2>&1 || true
  state="$(restore state </dev/null || echo unknown)"
  case "$state" in
    whole)
      if [ -n "$ran" ]; then
        docker compose up -d --no-recreate $ran
        echo "The restore failed. Nothing was changed, and the drive runs again as before." >&2
      else
        echo "The restore failed. Nothing was changed." >&2
      fi ;;
    unfinished*)
      echo "THE DRIVE IS DOWN: the restore stopped in the middle, and the database is not whole." >&2
      echo "Run the same command again, when the reason above is gone." >&2
      old="${state#unfinished}" old="${old# }"
      if [ -z "$old" ]; then echo "There was no database before." >&2
      else echo "Or go back to the database from before:  $0 back $old" >&2; fi ;;
    *)
      echo "THE DRIVE IS DOWN: the restore failed, and Docker does not say how far it came." >&2
      echo "Run the same command again, when Docker works." >&2 ;;
  esac
  exit 1
}
trap failed EXIT
trap 'exit 1' INT TERM
docker compose stop $parts
if [ "$key" = back ]; then restore back "$1"; else restore "$@"; fi
trap - EXIT INT TERM
docker compose up -d
echo "The drive starts again. It takes in what storage holds beyond the backup first."
