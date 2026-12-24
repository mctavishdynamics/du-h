#!/bin/sh
# Brings the database into the next major version of PostgreSQL, when the
# Compose file here names one that is newer than the data. The data goes by
# way of a dump into a new volume, and every table is counted on both sides.
# The old volume is not changed and stays, so there is a way back.
#
#   ./upgrade-database.sh            # with the new compose.yaml in place
#   ./upgrade-database.sh back       # to the old volume; put the old
#                                    # compose.yaml back too
#
# In deploy/shared, `cargo xtask deploy --upgrade-database` does this as part
# of an update. The drive is stopped meanwhile and not started here.
#
# The physical backups belong to one major version. So those of before are
# set aside in their volume, and new ones start at a new second place:
# BACKUP_REMOTE in .env gets the version at its end.
set -eu
trap '' HUP PIPE
cd "$(dirname "$0")"
say() { echo "$*" >&2; }
config="$(docker compose config --format json | tr -d '\n ')"
project="$(printf %s "$config" | sed 's/^{"name":"\([^"]*\)".*/\1/')"
database="$(docker compose --profile '*' config --services | grep -xE '(duh-)?database')"
service="$(docker compose --profile '*' config --services | grep -xE '(duh-)?service')"
new_image="$(docker compose config --images | grep '/postgres:')"
setting() { sed -n "s/^$1=//p" .env | tail -1; }
set_to() { # <name> <value>, which may be empty: then the line goes
  grep -v "^$1=" .env >.env.part || true
  [ -z "$2" ] || echo "$1=$2" >>.env.part
  chmod --reference=.env .env.part
  mv .env.part .env
}
volume="$(setting DATABASE_VOLUME)" volume="${volume:-${project}_database}"
# In the volume of the backups, as the user that owns them.
backups() { docker run --rm -u postgres --entrypoint sh -v "${project}_backups:/backups" -v "${project}_backup-log:/wal" "$new_image" -ec "$1"; }

if [ "${1:-}" = back ]; then
  [ -s .database-before ] || { say "there is nothing to go back to"; exit 2; }
  { read -r old_volume; read -r old_remote || true; read -r aside; } <.database-before
  docker compose stop "$service" "$database" backup
  backups "for f in base wal cluster last-base last-round; do rm -rf /backups/\$f; done
    [ ! -d /backups/$aside ] || { mv /backups/$aside/* /backups/ 2>/dev/null || true; rmdir /backups/$aside; }
    find /wal -type f -delete"
  if [ "$old_volume" = "${project}_database" ]; then set_to DATABASE_VOLUME ""; else set_to DATABASE_VOLUME "$old_volume"; fi
  set_to BACKUP_REMOTE "${old_remote#-}"
  rm .database-before
  say "The database is in the volume $old_volume again. What was written since the upgrade is in $volume only."
  exit
fi

major() { docker run --rm --entrypoint cat -v "$1:/data:ro" "$new_image" /data/PG_VERSION; }
docker pull -q "$new_image" >/dev/null 2>&1 || docker image inspect "$new_image" >/dev/null
docker volume inspect "$volume" >/dev/null 2>&1 || { say "there is no database volume $volume"; exit 2; }
from="$(major "$volume")"
to="$(printf %s "$new_image" | sed 's/.*\/postgres:\([0-9]*\).*/\1/')"
if [ "$from" = "$to" ]; then say "The database has version $to already."; exit; fi
[ "$from" -lt "$to" ] || { say "the database has version $from, and the Compose file names the older $to"; exit 2; }
new_volume="${project}_database-$to"
# The image that ran so far is here, unless its container was replaced.
ran="$(docker compose ps -aq "$database" | head -1)"
if [ -n "$ran" ]; then ran="$(docker inspect -f '{{.Config.Image}}' "$ran")"; fi
case "$ran" in *"postgres:$from"*) ;; *) ran="docker.io/library/postgres:$from-trixie" ;; esac
old_image="${OLD_IMAGE:-$ran}"
docker pull -q "$old_image" >/dev/null 2>&1 || docker image inspect "$old_image" >/dev/null
if docker volume inspect "$new_volume" >/dev/null 2>&1; then
  say "the volume $new_volume exists already, from an earlier try. If nothing in it is needed: docker volume rm $new_volume"
  exit 2
fi

old="$project-upgrade-from" new="$project-upgrade-to"
done_=
end() {
  docker rm -fv "$old" "$new" >/dev/null 2>&1 || true
  if [ -z "$done_" ]; then
    docker volume rm "$new_volume" >/dev/null 2>&1 || true
    say "The upgrade failed. The database in $volume is as it was."
  fi
}
trap end EXIT
trap 'exit 1' INT TERM
# The backup first, so that it ends with the last log.
docker compose stop "$service" >&2
docker compose stop backup "$database" >&2
# run <container> <volume> <image>: no network, and the drive's own user.
run() {
  docker run -d --name "$1" --network none -e PGDATA=/var/lib/postgresql/data -e POSTGRES_USER=drive -e POSTGRES_DB=drive \
    -e POSTGRES_PASSWORD_FILE=/run/password -v "$PWD/secrets/database-password:/run/password:ro" \
    -v "$2:/var/lib/postgresql/data" "$3" >/dev/null
  i=0
  # Its first start listens on the socket alone, before it is ready.
  until docker exec "$1" pg_isready -q -h 127.0.0.1 -U drive -d drive; do
    i=$((i + 1))
    [ "$(docker inspect -f '{{.State.Running}}' "$1")" = true ] && [ $i -lt 1200 ] || { docker logs --tail 20 "$1" >&2; return 1; }
    sleep 0.5
  done
}
count() {
  docker exec "$1" psql -U drive -d drive -XAtq -v ON_ERROR_STOP=1 -c "
    SELECT format('%s.%s ', schemaname, relname) ||
      (xpath('/row/c/text()', query_to_xml(format('SELECT count(*) AS c FROM %I.%I', schemaname, relname), false, true, '')))[1]::text
    FROM pg_stat_user_tables ORDER BY 1"
}
say "Copying the database from version $from into version $to ..."
run "$old" "$volume" "$old_image"
docker volume create --label "com.docker.compose.project=$project" --label com.docker.compose.volume=database "$new_volume" >/dev/null
run "$new" "$new_volume" "$new_image"
mark="$(mktemp -d)"
{ docker exec "$old" pg_dump -U drive -Fc drive || touch "$mark/failed"; } |
  docker exec -i "$new" pg_restore -U drive -d drive --exit-on-error
if [ -e "$mark/failed" ]; then rm -r "$mark"; exit 1; fi
count "$old" >"$mark/old"
count "$new" >"$mark/new"
if ! cmp -s "$mark/old" "$mark/new"; then
  say "the tables are not the same:"
  diff "$mark/old" "$mark/new" >&2 || true
  rm -r "$mark"
  exit 1
fi
say "$(wc -l <"$mark/new") tables with $(awk '{ n += $2 } END { print n + 0 }' "$mark/new") rows are the same on both sides."
rm -r "$mark"
docker exec "$new" psql -U drive -d drive -XAtqc ANALYZE
docker stop -t 60 "$new" "$old" >/dev/null

aside="other-$(date -u +%Y%m%dT%H%M%SZ)"
remote="$(setting BACKUP_REMOTE)"
printf '%s\n-%s\n%s\n' "$volume" "$remote" "$aside" >.database-before
backups "mkdir /backups/$aside
  for f in base wal cluster last-base last-round; do [ ! -e /backups/\$f ] || mv /backups/\$f /backups/$aside/; done
  find /wal -type f -delete"
set_to DATABASE_VOLUME "$new_volume"
[ -z "$remote" ] || set_to BACKUP_REMOTE "$(printf %s "$remote" | sed 's/-pg[0-9]*$//')-pg$to"
done_=yes
say "The database has version $to now, in the volume $new_volume. The volume $volume keeps the one of before:"
say "  ./upgrade-database.sh back       # returns to it"
say "  docker volume rm $volume         # deletes it, when all is well"
if [ -n "$remote" ]; then
  say "New backups go to $(setting BACKUP_REMOTE). Delete $remote when the new place has its first good backup."
fi
