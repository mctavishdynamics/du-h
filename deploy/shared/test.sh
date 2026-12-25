#!/bin/bash
# Backs up and restores the Pocket ID of deploy/shared with its real Compose
# file: a changed user comes back from the second place alone. It takes about a
# minute and touches only the project drive-id-test. Needs Docker.
set -euo pipefail
cd "$(dirname "$0")"
tmp="$(mktemp -d)"
export COMPOSE_PROJECT_NAME=drive-id-test COMPOSE_FILE="$tmp/compose.yaml:$tmp/test.yaml"
export DRIVE_VERSION=id-test ID_HOST=id.invalid EDGE_SUBNET=10.0.0.0/8 BACKUP_REMOTE=/remote
image=ghcr.io/mctavishdynamics/drive-backup:$DRIVE_VERSION
docker build -q --network host -t $image -f ../backup/Containerfile ../backup >/dev/null
docker run --rm --entrypoint age-keygen $image >"$tmp/key" 2>/dev/null
BACKUP_RECIPIENT="$(sed -n 's/^# public key: //p' "$tmp/key")"
export BACKUP_RECIPIENT
# As on the server: the Compose file, restore.sh and the secrets in one folder.
cp compose.yaml ../restore.sh "$tmp/"
mkdir "$tmp/secrets"
printf 'password' | tee "$tmp/secrets/database-password" "$tmp/secrets/database-url" >"$tmp/secrets/oidc-client-secret"
printf '0123456789abcdef0123456789abcdef' >"$tmp/secrets/pocket-id-key"
chmod 755 "$tmp" "$tmp/secrets"
cat >"$tmp/test.yaml" <<'YAML'
services:
  duh-service: { profiles: [never] }
  backup:
    environment: { BACKUP_LOG_SECONDS: 3 }
    volumes: ["remote:/remote"]
  id-backup:
    environment: { BACKUP_LOG_SECONDS: 3 }
  restore:
    volumes: ["remote:/remote"]
networks:
  edge: !override {}
volumes:
  remote:
YAML
c() { docker compose --profile restore "$@"; }
end() {
  code=$?
  [ $code = 0 ] || c logs --no-log-prefix backup id-backup duh-id | tail -40
  c down -v -t 2 >/dev/null 2>&1
  docker rmi $image >/dev/null 2>&1
  rm -rf "$tmp"
  exit $code
}
trap end EXIT
# Pocket ID starts on restored data only when the lock of the one before ran
# out, and Docker waits longer after each try.
until_ok() { for _ in $(seq 600); do if eval "$2"; then return; fi; sleep 0.5; done; echo "timed out: $1"; return 1; }
is() { [ "$2" = "$3" ] || { echo "FAIL $1: got '$2', want '$3'"; exit 1; }; echo "ok   $1"; }
# The database of Pocket ID, as its own user.
db() { c run --rm -T --no-deps --entrypoint sqlite3 restore-id /id/pocket-id.db ".timeout 10000" "$1" 2>/dev/null; }
user() { echo "INSERT INTO users (id, created_at, username, email, first_name, last_name, display_name, is_admin) VALUES ('$1', 0, '$1', '$1@example.org', '$1', '', '$1', 1)"; }

docker volume create --label com.docker.compose.project=drive-id-test --label com.docker.compose.volume=remote drive-id-test_remote >/dev/null
docker run --rm -u 0 --entrypoint chown -v drive-id-test_remote:/remote $image postgres /remote
c up -d --no-build duh-id duh-database backup id-backup 2>/dev/null
until_ok "Pocket ID" 'c logs id-backup 2>/dev/null | grep -q "no user yet"'
is "a sign-in without a user is no backup" "$(c exec -T id-backup sh -c 'ls /id-backups | grep -c age' || true)" 0
db "$(user anna)"
until_ok "the copy" 'c exec -T backup sh -c "ls /remote/id 2>/dev/null | grep -q age"'
until_ok "health" 'c exec -T id-backup id.sh healthy 2>/dev/null'
is "only encrypted files leave" "$(c exec -T backup sh -c 'head -qc 21 /remote/id/*')" age-encryption.org/v1

# The server is lost. The new one started first, with an empty sign-in.
c down -t 5 2>/dev/null
for v in id-data id-backups database backups backup-log; do docker volume rm "drive-id-test_$v" >/dev/null; done
c up -d --no-build duh-id id-backup 2>/dev/null
until_ok "the empty Pocket ID" '[ "$(db "SELECT count(*) FROM users")" = 0 ]'
age_key="$(docker run --rm --entrypoint age-keygen $image 2>/dev/null)"
if "$tmp/restore.sh" --id - <<<"$age_key" >/dev/null 2>&1; then echo "FAIL another key was accepted"; exit 1; fi
until_ok "Pocket ID after a wrong key" 'c ps --services --status running | grep -qx duh-id'
"$tmp/restore.sh" --id - <"$tmp/key" 2>"$tmp/err" || { cat "$tmp/err"; exit 1; }
grep -q "from /remote" "$tmp/err"
is "the users come back from the second place alone" "$(db 'SELECT group_concat(username) FROM users')" anna
until_ok "Pocket ID on its old data" '[ "$(c ps duh-id --format "{{.Health}}")" = healthy ]'
is "what was replaced is kept" "$(c run --rm -T --no-deps --entrypoint sh restore-id -c 'ls -d /id/before-*/pocket-id.db | wc -l' 2>/dev/null)" 1
