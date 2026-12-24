#!/bin/bash
# Brings a throwaway database into the next major version of PostgreSQL with
# upgrade-database.sh and the real Compose file, backs it up there, and goes
# back. It takes some minutes and touches only the project drive-upgrade-test.
# Needs Docker. NEXT names the image of the next version.
set -euo pipefail
cd "$(dirname "$0")/.."
next="${NEXT:-docker.io/library/postgres:18-trixie}"
tmp="$(mktemp -d)" name=drive-upgrade-test
present="$(sed -n 's/^    image: \(.*\/postgres:.*\)/\1/p' compose.yaml)"
to="$(sed 's/.*postgres:\([0-9]*\).*/\1/' <<<"$next")"
cp compose.yaml upgrade-database.sh "$tmp/"
mkdir "$tmp/secrets"
printf 'a password' | tee "$tmp/secrets/oidc-client-secret" "$tmp/secrets/database-url" >"$tmp/secrets/database-password"
image() { # <version> <base image>
  sed "s|^FROM .*|FROM $2|" backup/Containerfile | docker build -q --network host -t "$name:$1" -f - backup >/dev/null
}
image 17 "$present"
image "$to" "$next"
recipient="$(docker run --rm --entrypoint sh "$name:17" -c 'age-keygen 2>/dev/null' | sed -n 's/^# public key: //p')"
printf 'DRIVE_HOST=test.invalid\nBACKUP_RECIPIENT=%s\nBACKUP_REMOTE=/remote/drive\nTEST=17\n' "$recipient" >"$tmp/.env"
cat >"$tmp/test.yaml" <<YAML
services:
  caddy: { profiles: [never] }
  service: { profiles: [never] }
  backup:
    image: $name:\${TEST}
    build: !reset null
    environment: { BACKUP_LOG_SECONDS: 3 }
    volumes: ["remote:/remote"]
volumes:
  remote:
YAML
export COMPOSE_PROJECT_NAME=$name COMPOSE_FILE="$tmp/compose.yaml:$tmp/test.yaml"
cd "$tmp"
end() {
  code=$?
  set +e # What is gone already is no failure.
  [ $code = 0 ] || docker compose logs --no-log-prefix --tail 20 database backup
  docker compose down -v -t 2 >/dev/null 2>&1
  docker volume rm ${name}_database ${name}_database-$to >/dev/null 2>&1
  docker rmi "$name:17" "$name:$to" >/dev/null 2>&1
  rm -rf "$tmp"
  exit $code
}
trap end EXIT
is() { [ "$2" = "$3" ] || { echo "FAIL $1: got '$2', want '$3'"; exit 1; }; echo "ok   $1"; }
until_ok() { for _ in $(seq 240); do if eval "$2"; then return; fi; sleep 0.5; done; echo "timed out: $1"; return 1; }
q() { docker compose exec -T database psql -U drive -d drive -XAtqc "$1"; }
up() { docker compose up -d --no-build --wait database >/dev/null 2>&1; docker compose up -d --no-build backup >/dev/null 2>&1; }
backed_up() { until_ok "a backup of $1" 'docker compose exec -T backup backup.sh healthy 2>/dev/null && [ "$(q "SELECT state FROM backup_state" 2>/dev/null)" = good ]'; }

docker volume create --label com.docker.compose.project=$name --label com.docker.compose.volume=remote ${name}_remote >/dev/null
docker run --rm -u 0 --entrypoint chown -v ${name}_remote:/remote "$name:17" postgres /remote
up
q "CREATE TABLE t (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, name text UNIQUE, data bytea);
   INSERT INTO t (name, data) SELECT 'Ünit ' || i, decode(md5(i::text), 'hex') FROM generate_series(1, 5000) i;
   CREATE TABLE empty (id int); CREATE TABLE of_t (t bigint REFERENCES t);  INSERT INTO of_t SELECT id FROM t WHERE id % 2 = 0"
sum() { q "SELECT md5(string_agg(t::text, ',' ORDER BY id)) || (SELECT count(*) FROM of_t) FROM t"; }
want="$(sum)"
backed_up "version 17"
is "nothing to do in the same version" "$(./upgrade-database.sh 2>&1 | tail -1)" "The database has version 17 already."

sed -i "s|image: .*/postgres:.*|image: $next|" compose.yaml
# A copy that cannot be made leaves everything as it is.
docker volume create ${name}_database-$to >/dev/null
if ./upgrade-database.sh 2>err; then echo "FAIL it wrote over a volume"; exit 1; fi
grep -q "exists already" err || { cat err; exit 1; }
docker volume rm ${name}_database-$to >/dev/null
OLD_IMAGE="$next" ./upgrade-database.sh >/dev/null 2>err && { echo "FAIL the wrong server opened it"; exit 1; }
grep -q "is as it was" err || { cat err; exit 1; }
is "a failed upgrade leaves the setting" "$(grep -c DATABASE_VOLUME .env || true)" 0
is "and no volume" "$(docker volume ls -q | grep -c "^${name}_database-[0-9]" || true)" 0

./upgrade-database.sh 2>err || { cat err; exit 1; }
grep "rows are the same" err
sed -i "s/^TEST=.*/TEST=$to/" .env
up
is "the server has the next version" "$(q "SHOW server_version_num" | cut -c1-2)" "$to"
is "every row is there" "$(sum)" "$want"
q "INSERT INTO t (name) VALUES ('later')"
is "numbers go on" "$(q "SELECT id FROM t WHERE name = 'later'")" 5001
backed_up "version $to"
is "new backups have a place of their own" "$(docker compose exec -T backup sh -c 'ls /remote | xargs')" "drive drive-pg$to"

./upgrade-database.sh back 2>/dev/null
sed -i "s|image: .*/postgres:.*|image: $present|" compose.yaml
sed -i 's/^TEST=.*/TEST=17/' .env
docker compose exec -T backup true 2>/dev/null || true
up
is "the way back" "$(sum)" "$want"
is "its settings" "$(grep -c -e DATABASE_VOLUME -e pg$to .env || true)" 0
before="$(docker compose exec -T backup sh -c 'ls /remote/drive/wal | wc -l')"
q "INSERT INTO t (name) VALUES ('after the way back')"
until_ok "its backups go on" '[ "$(docker compose exec -T backup sh -c "ls /remote/drive/wal | wc -l")" -gt '"$before"' ]'
echo "ok   its backups go on in their old place"
