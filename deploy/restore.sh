#!/bin/sh
# Restores PostgreSQL from the encrypted backups and starts the drive again.
# The present database is kept in the volume before-restore.
#
#   deploy/restore.sh drive-backup.key ["2027-01-31 14:00:00+00"]
#
# "-" reads the key from standard input, so that it never has to be stored
# on the server:  ssh server drive/deploy/restore.sh - < drive-backup.key
set -eu
key="${1:?usage: restore.sh <private key file | -> [time]}"
shift
case "$key" in - | /*) ;; *) key="$PWD/$key" ;; esac
cd "$(dirname "$0")"
compose() { docker compose -f compose.yaml "$@"; }
# An older setup.sh kept this from the container, which has its own user.
chmod 644 secrets/database-password
# Built first, so that nothing stops for a build that fails. deploy/shared
# brings its images along and builds nothing.
if [ -d backup ]; then compose --profile restore build -q backup; fi
compose stop $(compose config --services | grep -E '^(duh-)?(service|backup|database)$')
if [ "$key" = - ]; then compose --profile restore run --rm -T restore "$@"
else compose --profile restore run --rm -T restore "$@" <"$key"; fi
compose up -d
echo "The drive starts again. It takes in what storage holds beyond the backup first."
