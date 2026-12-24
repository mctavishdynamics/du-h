#!/bin/bash
# Backs up and restores a throwaway database with the real Compose file:
# everything, a point in time, and from the remote copy after the server is
# lost, also when a new server ran first. It takes about five minutes and
# touches only the project drive-backup-test. Needs Docker.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
export DRIVE_HOST=test.invalid COMPOSE_PROJECT_NAME=drive-backup-test
export COMPOSE_FILE="$PWD/compose.yaml:$tmp/test.yaml"
image=drive-backup-test
printf 'first password' >"$tmp/password"
chmod 644 "$tmp/password"
docker build -q --network host -t $image -f backup/Containerfile backup >/dev/null
docker run --rm --entrypoint age-keygen $image >"$tmp/key" 2>/dev/null
docker run --rm --entrypoint age-keygen $image >"$tmp/other" 2>/dev/null
BACKUP_RECIPIENT="$(sed -n 's/^# public key: //p' "$tmp/key")"
export BACKUP_RECIPIENT BACKUP_REMOTE=/remote BACKUP_KEEP=3
cat >"$tmp/test.yaml" <<YAML
services:
  # Not part of this test, also when restore.sh starts everything.
  caddy: { profiles: [never] }
  service: { profiles: [never] }
  backup:
    image: $image
    build: { network: host }
    environment: { BACKUP_LOG_SECONDS: 3, BACKUP_TEST_TRIES: 2, BACKUP_TEST_PAUSE: 1, BACKUP_EVERY_SECONDS: "\${EVERY:-86400}" }
    volumes: ["remote:/remote"]
  restore:
    image: $image
    volumes: ["remote:/remote"]
volumes:
  remote:
secrets:
  database-password: { file: $tmp/password }
YAML
c() { docker compose --profile restore "$@"; }
end() {
  code=$?
  [ $code = 0 ] || c logs --no-log-prefix backup | tail -30
  c down -v -t 2 >/dev/null 2>&1
  docker rmi $image >/dev/null 2>&1
  exit $code
}
trap end EXIT
q() { c exec -T database psql -U drive -d drive -XAtqc "$1"; }
until_ok() { for _ in $(seq 120); do if eval "$2"; then return; fi; sleep 0.5; done; echo "timed out: $1"; return 1; }
inside() { c run --rm -T --no-deps --entrypoint bash restore -c "$1" 2>/dev/null; }
rows() { q "SELECT string_agg(name, ',' ORDER BY id) FROM t"; }
is() { [ "$2" = "$3" ] || { echo "FAIL $1: got '$2', want '$3'"; exit 1; }; echo "ok   $1"; }
# The command of the operator, with the key on standard input.
restore() { ./restore.sh - "$@" 2>"$tmp/err"; }
or_say() { "$@" || { cat "$tmp/err" >&2; exit 1; }; }
up() { c up -d --no-build database backup 2>/dev/null; until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'; }
logs() { c logs --no-log-prefix backup; }

# The remote folder of the test belongs to the user of the container.
docker volume create --label com.docker.compose.project=drive-backup-test --label com.docker.compose.volume=remote drive-backup-test_remote >/dev/null
docker run --rm -u 0 --entrypoint chown -v drive-backup-test_remote:/remote $image postgres /remote
c up -d --no-build database backup 2>/dev/null
until_ok "the first base backup" 'c exec -T backup test -f /backups/last-round 2>/dev/null'
until_ok "health" 'c exec -T backup backup.sh healthy'
state() { q "SELECT state FROM backup_state"; }
until_ok "the state for the service" '[ "$(state 2>/dev/null)" = good ]'
tested() { q "SELECT coalesce(problem, 'passed') FROM backup_tests WHERE finished_at IS NOT NULL ORDER BY started_at DESC LIMIT 1"; }
is "the first backup was restored as a test" "$(tested)" passed
is "nothing of the test is left" "$(c exec -T backup sh -c 'ls -A /dev/shm /var/tmp | grep -c restore-test' || true)" 0
q "CREATE TABLE t (id serial, name text); INSERT INTO t (name) VALUES ('one'), ('two')"
sleep 1.2; moment="$(q 'SELECT now()')"; sleep 1.2
q "INSERT INTO t (name) VALUES ('three')"
sealed() { c exec -T backup sh -c 'ls /backups/wal | wc -l'; }
n="$(sealed)"; until_ok "the log" '[ "$(sealed)" -gt '"$n"' ]'
is "only encrypted files leave the server" "$(inside 'for f in $(find /remote -type f ! -name "last-*" ! -name cluster); do head -c 21 $f; echo; done | sort -u')" age-encryption.org/v1

started() { docker inspect -f '{{.State.StartedAt}}' "$(c ps -q database)"; }
before="$(started)"
if restore <"$tmp/other" >/dev/null; then echo "FAIL another key was accepted"; exit 1; fi
grep -q "the key does not open" "$tmp/err" || { cat "$tmp/err"; exit 1; }
if restore "2001-01-01" <"$tmp/key" >/dev/null; then echo "FAIL a time without a backup was accepted"; exit 1; fi
is "a wrong key or time stops nothing" "$(started) $(rows)" "$before one,two,three"

# A restore that fails after the stop, before and after it replaced anything.
# The key opens the first part of the backup, but its end is damaged.
c exec -T backup sh -c 'cp /backups/base/*.age /backups/whole; for f in /backups/base/*.age; do head -c -1000 /backups/whole >$f; done'
if restore <"$tmp/key" >/dev/null; then echo "FAIL a damaged backup was accepted"; exit 1; fi
grep -q "Nothing was changed, and the drive runs again" "$tmp/err" || { cat "$tmp/err"; exit 1; }
until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'
is "a damaged backup changes nothing" "$(rows)" one,two,three
c exec -T backup sh -c 'for f in /backups/base/*.age; do cat /backups/whole >$f; done; rm /backups/whole'
# The password cannot be set, which comes after the replacement.
mv "$tmp/password" "$tmp/kept"; printf "x' not SQL" >"$tmp/password"
if restore <"$tmp/key" >/dev/null; then echo "FAIL a failed restore was accepted"; exit 1; fi
back="$(sed -n 's/.*\(back [0-9TZ]*\)$/\1/p' "$tmp/err")"
grep -q "THE DRIVE IS DOWN" "$tmp/err" && [ -n "$back" ] || { cat "$tmp/err"; exit 1; }
is "nothing runs on half a database" "$(c ps --services --status running | xargs)" ""
mv "$tmp/kept" "$tmp/password"
or_say ./restore.sh $back >/dev/null 2>"$tmp/err"
until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'
is "the way back that it names works" "$(rows)" one,two,three
until_ok "a round after it" 'c exec -T backup test -f /backups/last-base 2>/dev/null'
inside 'rm -rf /before-restore/*'

# An installation from before the backups had a mark gets it.
c exec -T backup rm /backups/cluster /remote/cluster
until_ok "the marks" 'c exec -T backup cmp -s /backups/cluster /remote/cluster'
echo "ok   backups without a mark are taken over"

# The volumes are whole: also what no round has encrypted yet comes back.
c stop -t 5 backup 2>/dev/null
c up -d --no-build backup 2>/dev/null; sleep 2
q "INSERT INTO t (name) VALUES ('four')"; sleep 1
printf 'second password' >"$tmp/password"
or_say restore <"$tmp/key" >/dev/null
until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'
is "everything comes back" "$(rows)" one,two,three,four
is "the password file counts" "$(c exec -T -e PGPASSWORD='second password' database psql -h "$(c exec -T database hostname | tr -d '\r')" -U drive -d drive -XAtqc 'SELECT 1')" 1
until_ok "a base backup of the restored database" 'c exec -T backup sh -c "ls /backups/base | grep -q _00000002"'
is "the old database is kept" "$(inside 'ls /before-restore | wc -l')" 1

or_say restore "$moment" <"$tmp/key" >/dev/null
until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'
is "a point in time" "$(rows)" one,two
until_ok "its base backup" 'c exec -T backup sh -c "ls /remote/base | grep -q _00000003"'
# They go after the restore test of the newest.
until_ok "the end of its restore test" '[ "$(c exec -T backup sh -c "ls /remote/base | wc -l")" -le 3 ]'
is "old base backups go, here and there" "$(c exec -T backup sh -c 'ls /backups/base | wc -l; ls /remote/base | wc -l' | xargs)" "3 3"
# A second place that takes nothing: the test fails and says why.
own() { docker run --rm -u 0 --entrypoint chown -v drive-backup-test_remote:/remote $image "$@"; }
own root /remote /remote/base /remote/wal
c exec -T backup rm /backups/last-base
until_ok "a failed test" '[ "$(tested)" = "the backup cannot be copied to its second place" ]'
own -R postgres /remote
c exec -T backup rm /backups/last-base
until_ok "a test that passes again" '[ "$(tested)" = passed ]'
echo "ok   a failed restore test is recorded, and so is the next good one"

q "INSERT INTO t (name) VALUES ('five')"
n="$(sealed)"; until_ok "the log" '[ "$(sealed)" -gt '"$((n + 1))"' ]'

# A typing error in .env.
BACKUP_RECIPIENT=agel c up -d --no-build backup 2>/dev/null
until_ok "the state of backups that are off" '[ "$(state)" = off ]'
if c exec -T backup backup.sh healthy 2>/dev/null; then echo "FAIL backups that are off look healthy"; exit 1; fi
c up -d --no-build backup 2>/dev/null
until_ok "the state of backups that are on again" '[ "$(state)" = good ]'
echo "ok   backups that are off say so"

# The server is lost: only the remote copy is left.
lose() {
  c down -t 5 2>/dev/null
  for v in database backups backup-log before-restore; do docker volume rm -f "drive-backup-test_$v" >/dev/null; done
}
lose
or_say restore <"$tmp/key" >/dev/null
until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'
is "from the remote copy alone" "$(rows)" one,two,five
until_ok "backups after it" 'c exec -T backup sh -c "ls /remote/base | grep -q _00000004"'

# The new server ran first: its empty database makes backups of its own, whose
# log files have the names of the lost ones.
remote_files() { docker run --rm --entrypoint sh -v drive-backup-test_remote:/remote:ro $image -c 'cd /remote && find . -type f -exec sha256sum {} + | sort'; }
for mark in with without; do
  lose
  [ $mark = with ] || docker run --rm --entrypoint rm -v drive-backup-test_remote:/remote $image /remote/cluster
  want="$(remote_files)"
  up
  until_ok "the refusal" 'logs | grep -q "NOTHING IS COPIED"'
  n="$(sealed)"; q "CREATE TABLE new (id int)"; until_ok "its own log" '[ "$(sealed)" -gt '"$n"' ]'
  is "an empty database copies nothing over a remote $mark a mark" "$(remote_files | sha256sum)" "$(sha256sum <<<"$want")"
  if c exec -T backup backup.sh healthy 2>/dev/null; then echo "FAIL it says that it is healthy"; exit 1; fi
  or_say restore <"$tmp/key" >/dev/null
  until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'
  is "the lost database comes back, not the empty one" "$(rows)" one,two,five
  is "the backups of the empty one are kept" "$(inside 'ls -d /backups/other-*/base /before-restore/*Z | wc -l')" 2
  until_ok "copies again" 'c exec -T backup backup.sh healthy 2>/dev/null'
done

# Only the database was lost: the backups beside it are not written over.
c down -t 5 2>/dev/null; docker volume rm drive-backup-test_database >/dev/null
digests() { inside 'find /backups/base /backups/wal -type f -exec sha256sum {} + | sort | sha256sum'; }
want="$(digests)"
up; until_ok "the refusal" 'logs | grep -q "NO BACKUPS: this server holds the backups of another"'
sleep 5
is "backups on this server are safe from an empty database too" "$(digests)" "$want"
or_say restore <"$tmp/key" >/dev/null
until_ok "the database" 'q "SELECT 1" >/dev/null 2>&1'
is "and restore it" "$(rows)" one,two,five
