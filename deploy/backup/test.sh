#!/bin/bash
# Backs up and restores a throwaway database with the real Compose file:
# everything, a point in time, and from the remote copy after the server is
# lost. It takes about three minutes and touches only the project
# drive-backup-test. Needs Docker, and age on the path or in the image.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
export DRIVE_HOST=test.invalid
printf 'first password' >"$tmp/password"
chmod 644 "$tmp/password"
docker build -q --network host -t drive-backup -f backup/Containerfile backup >/dev/null
docker run --rm --entrypoint age-keygen drive-backup >"$tmp/key" 2>/dev/null
docker run --rm --entrypoint age-keygen drive-backup >"$tmp/other" 2>/dev/null
BACKUP_RECIPIENT="$(sed -n 's/^# public key: //p' "$tmp/key")"
export BACKUP_RECIPIENT BACKUP_REMOTE=/remote BACKUP_KEEP=2
cat >"$tmp/test.yaml" <<YAML
services:
  backup:
    environment: { BACKUP_LOG_SECONDS: 3, BACKUP_TEST_TRIES: 2, BACKUP_TEST_PAUSE: 1, BACKUP_EVERY_SECONDS: "\${EVERY:-86400}" }
    volumes: ["remote:/remote"]
  restore:
    volumes: ["remote:/remote"]
volumes:
  remote:
secrets:
  database-password: { file: $tmp/password }
YAML
c() { docker compose -p drive-backup-test -f compose.yaml -f "$tmp/test.yaml" --profile restore "$@"; }
end() {
  code=$?
  [ $code = 0 ] || c logs --no-log-prefix backup | tail -30
  c down -v -t 2 >/dev/null 2>&1
  exit $code
}
trap end EXIT
q() { c exec -T database psql -U drive -d drive -XAtqc "$1"; }
until_ok() { for _ in $(seq 120); do if eval "$2"; then return; fi; sleep 0.5; done; echo "timed out: $1"; return 1; }
inside() { c run --rm -T --no-deps --entrypoint bash restore -c "$1" 2>/dev/null; }
rows() { q "SELECT string_agg(name, ',' ORDER BY id) FROM t"; }
is() { [ "$2" = "$3" ] || { echo "FAIL $1: got '$2', want '$3'"; exit 1; }; echo "ok   $1"; }
restore() { c stop -t 5 backup database 2>/dev/null; c run --rm -T restore "$@"; }

# The remote folder of the test belongs to the user of the container.
docker volume create --label com.docker.compose.project=drive-backup-test --label com.docker.compose.volume=remote drive-backup-test_remote >/dev/null
docker run --rm -u 0 --entrypoint chown -v drive-backup-test_remote:/remote drive-backup postgres /remote
c up -d --no-build database backup 2>/dev/null
until_ok "the first base backup" 'c exec -T backup test -f /backups/last-round 2>/dev/null'
until_ok "health" 'c exec -T backup backup.sh healthy'
tested() { q "SELECT coalesce(problem, 'passed') FROM backup_tests WHERE finished_at IS NOT NULL ORDER BY started_at DESC LIMIT 1"; }
is "the first backup was restored as a test" "$(tested)" passed
is "nothing of the test is left" "$(c exec -T backup sh -c 'ls -A /dev/shm /var/tmp | grep -c restore-test' || true)" 0
q "CREATE TABLE t (id serial, name text); INSERT INTO t (name) VALUES ('one'), ('two')"
sleep 1.2; moment="$(q 'SELECT now()')"; sleep 1.2
q "INSERT INTO t (name) VALUES ('three')"
sealed() { c exec -T backup sh -c 'ls /backups/wal | wc -l'; }
n="$(sealed)"; until_ok "the log" '[ "$(sealed)" -gt '"$n"' ]'
is "only encrypted files leave the server" "$(inside 'for f in $(find /remote -type f ! -name "last-*"); do head -c 21 $f; echo; done | sort -u')" age-encryption.org/v1

if restore <"$tmp/other" 2>"$tmp/err"; then echo "FAIL another key was accepted"; exit 1; fi
c start database 2>/dev/null; until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'
is "a wrong key changes nothing" "$(rows)" one,two,three

# The volumes are whole: also what no round has encrypted yet comes back.
c stop -t 5 backup 2>/dev/null
c up -d --no-build backup 2>/dev/null; sleep 2
q "INSERT INTO t (name) VALUES ('four')"; sleep 1
printf 'second password' >"$tmp/password"
restore <"$tmp/key" 2>"$tmp/err" || { cat "$tmp/err"; exit 1; }
c up -d --no-build database backup 2>/dev/null; until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'
is "everything comes back" "$(rows)" one,two,three,four
is "the password file counts" "$(c exec -T -e PGPASSWORD='second password' database psql -h "$(c exec -T database hostname | tr -d '\r')" -U drive -d drive -XAtqc 'SELECT 1')" 1
until_ok "a base backup of the restored database" 'c exec -T backup sh -c "ls /backups/base | grep -q _00000002"'
is "the old database is kept" "$(inside 'ls /before-restore | wc -l')" 1

restore "$moment" <"$tmp/key" 2>"$tmp/err" || { cat "$tmp/err"; exit 1; }
c up -d --no-build database backup 2>/dev/null; until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'
is "a point in time" "$(rows)" one,two
until_ok "its base backup" 'c exec -T backup sh -c "ls /remote/base | grep -q _00000003"'
# They go after the restore test of the newest.
until_ok "the end of its restore test" '[ "$(c exec -T backup sh -c "ls /remote/base | wc -l")" -le 2 ]'
is "old base backups go, here and there" "$(c exec -T backup sh -c 'ls /backups/base | wc -l; ls /remote/base | wc -l' | xargs)" "2 2"
# A second place that takes nothing: the test fails and says why.
own() { docker run --rm -u 0 --entrypoint chown -v drive-backup-test_remote:/remote drive-backup "$@"; }
own root /remote /remote/base /remote/wal
c exec -T backup rm /backups/last-base
until_ok "a failed test" '[ "$(tested)" = "the backup cannot be copied to its second place" ]'
own -R postgres /remote
c exec -T backup rm /backups/last-base
until_ok "a test that passes again" '[ "$(tested)" = passed ]'
echo "ok   a failed restore test is recorded, and so is the next good one"

q "INSERT INTO t (name) VALUES ('five')"
n="$(sealed)"; until_ok "the log" '[ "$(sealed)" -gt '"$((n + 1))"' ]'

# The server is lost: only the remote copy is left.
c down -t 2 2>/dev/null
for v in database backups backup-log before-restore; do docker volume rm "drive-backup-test_$v" >/dev/null; done
c run --rm -T --no-deps restore <"$tmp/key" 2>"$tmp/err" || { cat "$tmp/err"; exit 1; }
c up -d --no-build database 2>/dev/null; until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'
is "from the remote copy alone" "$(rows)" one,two,five
