#!/bin/bash
# Tries an image on this computer as it goes live: a first installation of the
# version before, with setup.sh, then the real update, and then one that never
# becomes healthy. Files go through the real Caddyfile to the command line and
# back. `cargo xtask test-deploy` runs it and gives it what it needs:
#
#   test-deploy.sh <new version> <version before>
#   DRIVE      the command `drive`, and DRIVE_BEFORE that of the version before
#   LAUNCH     the script that starts an update on a server
#   UPDATE     the update script
#   ALLOW      what the update may do, as the update script takes it
#   BEFORE     a folder with the files that the version before has on a server
#
# It takes some minutes and touches only what is named drive-deploy-test.
set -euo pipefail
cd "$(dirname "$0")/.."
images=ghcr.io/mctavishdynamics/drive
read -r way more <<<"${ALLOW:-way-back}"
new="$1" old="$2" name=drive-deploy-test
tmp="$(mktemp -d)" server="$tmp/server" log="$tmp/log"
mkdir -p "$server" "$tmp/bin" "$tmp/home" "$tmp/run" "$tmp/files"
chmod 700 "$tmp/run"
docker="$(command -v docker)"
export DOCKER_REAL="$docker"
# The docker of the "server": the shared network has a name of its own here,
# and images of this computer stay.
cat >"$tmp/bin/docker" <<'SH'
#!/bin/bash
[ "$1" != rmi ] || exit 0
if [ "$1" = network ]; then set -- "${@/#edge/drive-deploy-test-edge}"; fi
exec "$DOCKER_REAL" "$@"
SH
chmod +x "$tmp/bin/docker"
free_port() { python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'; }
web="$(free_port)" dex="$(free_port)"
export COMPOSE_PROJECT_NAME=$name COMPOSE_FILE=compose.yaml:test.yaml
here() { (cd "$server" && PATH="$tmp/bin:$PATH" "$@"); }
c() { here docker compose "$@"; }
end() {
  code=$?
  set +e
  if [ $code != 0 ]; then
    echo "--- the last lines of the containers"
    c logs --no-log-prefix --tail 15 duh-service duh-id caddy dex 2>/dev/null || true
    c --profile convert --profile fetch logs --no-log-prefix --tail 5 duh-converter duh-fetcher 2>/dev/null || true
    tail -20 "$log" 2>/dev/null || true
  fi
  [ -z "${daemon:-}" ] || { kill "$daemon" 2>/dev/null; wait "$daemon" 2>/dev/null; }
  c --profile restore --profile convert --profile fetch down -v -t 2 >/dev/null 2>&1
  "$docker" network rm $name-edge >/dev/null 2>&1
  "$docker" rmi "$images-service:$name-sick" "$images-backup:$name-sick" "$images-converter:$name-sick" "$images-fetcher:$name-sick" >/dev/null 2>&1
  rm -rf "$tmp"
  exit $code
}
trap end EXIT
fail() { echo "FAIL $*"; exit 1; }
ok() { echo "ok   $*"; }

# update <version> <folder with its files>: as `cargo xtask deploy` does it.
update() {
  mkdir "$server/.new-test"
  cp -p "$2"/* "$server/.new-test/"
  here sh -c "$LAUNCH" sh "$server" "$1" update "$way" .new-test "$more" <"$UPDATE" >"$log" 2>&1
}
says() { c exec -T duh-service curl -s http://127.0.0.1:8080/healthz | sed -n 's/.*"commit":"\([^"]*\)".*/\1/p'; }

mkdir "$tmp/files-new"
cp -p shared/compose.yaml worker/seccomp.json restore.sh upgrade-database.sh "$tmp/files-new/"

# -- a first installation, of the version before
cp setup.sh service.toml.example "$server/"
key="$("$docker" run --rm --entrypoint age-keygen "$images-backup:$new" 2>/dev/null)"
recipient="$(sed -n 's/^# public key: //p' <<<"$key")"
here ./setup.sh --shared drive.localhost id.localhost "$recipient" >"$log"
cat >"$server/test.yaml" <<YAML
services:
  caddy:
    image: $(sed -n 's/^    image: \(.*caddy:.*\)/\1/p' compose.yaml)
    environment: { DRIVE_HOST: "http://localhost:$web", ID_HOST: "http://id.localhost:$web" }
    volumes: ["$PWD/shared/Caddyfile:/etc/caddy/Caddyfile:ro"]
    ports: ["127.0.0.1:$web:$web"]
    networks: [edge]
  dex:
    image: $(sed -n 's/^    image: \(.*dex:.*\)/\1/p' try/compose.yaml)
    command: ["dex", "serve", "/etc/dex/config.yaml"]
    volumes: ["./dex.yaml:/etc/dex/config.yaml:ro"]
    tmpfs: ["/var/dex:mode=1777"]
    ports: ["127.0.0.1:$dex:$dex"]
    networks: { edge: { aliases: [dex.localhost] } }
  backup:
    environment: { BACKUP_LOG_SECONDS: 5 }
networks:
  edge: !override { external: true, name: $name-edge }
YAML
sed -e "s/5556/$dex/" -e "s/localhost:8088/localhost:$web/" try/dex.yaml >"$server/dex.yaml"
chmod 644 "$server/dex.yaml"
update "$old" "$BEFORE" || fail "the first installation of $old: $(tail -30 "$log")"
grep -q "for the first time" "$log" || fail "a first installation that does not say so"
ok "the first installation of $old"
here ./setup.sh --sign-in anna anna@example.org >"$log" 2>&1 || fail "the setup of Pocket ID"
grep -q "https://id.localhost/lc/" "$log" || fail "no address for the first sign-in"
grep -q '^owner_subject = "[0-9a-f-]\{36\}"' "$server/service.toml" || fail "the owner is not in service.toml"
grep -q '^pid_cs_' "$server/secrets/oidc-client-secret" || fail "the secret of the client is missing"
here ./setup.sh --sign-in anna anna@example.org >"$log" 2>&1 || fail "the second setup of Pocket ID"
if grep -q "^created" "$log"; then fail "the second setup changed something"; fi
curl -sf "http://id.localhost:$web/.well-known/openid-configuration" | grep -q '"issuer":"https://id.localhost"' || fail "Pocket ID behind the proxy"
ok "Pocket ID has its owner and clients, once"

# Its sign-in needs a passkey. The rest uses Dex, which takes a password.
sed -i -e "s|^issuer = .*|issuer = \"http://dex.localhost:$dex/dex\"|" -e "s|^public_url = .*|public_url = \"http://localhost:$web\"|" \
  -e '/^owner_subject/d' "$server/service.toml"
printf only-for-trying-it-out >"$server/secrets/oidc-client-secret"
c up -d --wait --force-recreate duh-service >/dev/null 2>&1

# -- a computer with the command line
drive() { "${command[@]}" "$@"; }
# computer <command>: it runs this version of the command line from now on.
computer() {
  if [ -n "${daemon:-}" ]; then kill "$daemon"; wait "$daemon" || true; fi
  command=(env -u DBUS_SESSION_BUS_ADDRESS -u XDG_DATA_HOME -u XDG_CONFIG_HOME -u XDG_STATE_HOME -u XDG_CACHE_HOME
    HOME="$tmp/home" XDG_RUNTIME_DIR="$tmp/run" "$1")
  rm -f "$tmp/run/drive/daemon.sock"
  "${command[@]}" daemon >>"$tmp/daemon.log" 2>&1 &
  daemon=$!
  for _ in $(seq 50); do [ -S "$tmp/run/drive/daemon.sock" ] && break; sleep 0.2; done
}
computer "$DRIVE_BEFORE"
drive sign-in --service "http://localhost:$web" --no-browser >"$tmp/sign-in" 2>&1 &
signing=$!
for _ in $(seq 50); do grep -q "/auth?" "$tmp/sign-in" && break; sleep 0.2; done
address="$(grep -o "http://dex[^ ]*/auth?[^ ]*" "$tmp/sign-in" | head -1 || true)"
[ -n "$address" ] || fail "no address to sign in: $(cat "$tmp/sign-in")"
curl -sfL -c "$tmp/jar" -b "$tmp/jar" "$address" >"$tmp/form"
form="$(sed -n 's/.*<form.*action="\([^"]*\)".*/\1/p' "$tmp/form" | head -1 | sed 's/&amp;/\&/g')"
[ -n "$form" ] || fail "no sign-in form at $address: $(head -c 3000 "$tmp/form")"
curl -sfL -c "$tmp/jar" -b "$tmp/jar" --data-urlencode login=owner@example.org --data-urlencode password=password \
  "http://dex.localhost:$dex$form" >/dev/null || fail "the sign-in"
wait $signing || fail "the sign-in of the command line: $(cat "$tmp/sign-in")"
printf 'a passphrase of the test' >"$tmp/passphrase"
drive create-vault --service "http://localhost:$web" --passphrase-file "$tmp/passphrase" --kit-out "$tmp/kit.txt" >/dev/null
# More than one segment of the largest size, 64 MiB.
head -c 70000000 /dev/urandom >"$tmp/files/large.bin"
echo "from before" >"$tmp/files/before.txt"
put() { drive upload "$1" / --wait >/dev/null || fail "the upload of $1"; }
# back <file>: it comes back the same.
back() {
  rm -rf "$tmp/back"; mkdir "$tmp/back"
  drive download "/$(basename "$1")" "$tmp/back" --wait >/dev/null || fail "the download of $1"
  cmp "$1" "$tmp/back/$(basename "$1")" || fail "$1 came back changed"
}
put "$tmp/files/before.txt"; back "$tmp/files/before.txt"
ok "a vault and a file with $old, server and computer"

# -- the update
if ! grep -q 'id-backup:' "$BEFORE/compose.yaml"; then ok "$old did not back up Pocket ID yet"; fi
sed -i 's/^networks:$/  id-backup:\n    environment: { BACKUP_LOG_SECONDS: 5 }\nnetworks:/' "$server/test.yaml"
update "$new" "$tmp/files-new" || fail "the update to $new: $(cat "$log")"
if grep -E "WARNING|going back" "$log"; then fail "the update has something to complain about"; fi
[ "$(says)" = "$new" ] || fail "the service says that it is $(says), not $new"
echo "from between" >"$tmp/files/between.txt"
back "$tmp/files/before.txt"
put "$tmp/files/between.txt"; back "$tmp/files/between.txt"
ok "a computer with $old works with a server of $new"
computer "$DRIVE"
drive unlock --passphrase-file "$tmp/passphrase" >/dev/null || fail "the unlock after the update of the computer"
back "$tmp/files/before.txt"; back "$tmp/files/between.txt"
put "$tmp/files/large.bin"; back "$tmp/files/large.bin"
ok "$new reads the file of $old, and takes a segment of the largest size"
curl -sf "http://localhost:$web/" | grep -qi "<script" || fail "the web app is missing"
(cd "$tmp/back" && for f in recovery-reader.zip recovery-reader.zip.sha256; do
  curl -sfO "http://localhost:$web/download/$f" || exit 1
done && sha256sum --quiet -c recovery-reader.zip.sha256) || fail "the download of the recovery readers"
ok "the web app and the recovery readers are there"

# -- the converter, which is off until the operator wants it
if c ps --services | grep -q converter; then fail "the converter runs and nobody asked for it"; fi
echo "COMPOSE_PROFILES=convert" >>"$server/.env"
printf '\n[converter]\nurl = "http://duh-converter:8090"\n' >>"$server/service.toml"
c up -d --wait --force-recreate duh-service duh-converter >"$log" 2>&1 || fail "the converter does not start: $(cat "$log")"
for _ in $(seq 25); do key="$(c exec -T duh-service curl -s http://duh-converter:8090/key || true)"; [ -z "$key" ] || break; sleep 0.2; done
[[ "$key" = age1* ]] || fail "the converter gives no key: $key"
if c exec -T duh-converter bash -c 'exec 3<>/dev/tcp/duh-database/5432' 2>/dev/null; then fail "the converter reaches the database"; fi
c exec -T duh-converter bash -c 'exec 3<>/dev/tcp/duh-service/8080' || fail "the converter does not reach the service"
[ -z "$("$docker" inspect -f '{{range .Mounts}}{{.Type}} {{end}}' "$(c ps -q duh-converter)")" ] || fail "the converter has a volume"
ok "the converter is off at first, then runs, without a volume and without the database"

# -- the fetcher, which is off until the operator wants it
if c ps --services | grep -q fetcher; then fail "the fetcher runs and nobody asked for it"; fi
sed -i 's/^COMPOSE_PROFILES=.*/COMPOSE_PROFILES=convert,fetch/' "$server/.env"
printf '\n[fetcher]\nurl = "http://duh-fetcher:8091"\n' >>"$server/service.toml"
c up -d --wait --force-recreate duh-service duh-fetcher >"$log" 2>&1 || fail "the fetcher does not start: $(cat "$log")"
for _ in $(seq 25); do key="$(c exec -T duh-service curl -s http://duh-fetcher:8091/key || true)"; [ -z "$key" ] || break; sleep 0.2; done
[[ "$key" = age1* ]] || fail "the fetcher gives no key: $key"
if c exec -T duh-fetcher bash -c 'exec 3<>/dev/tcp/duh-database/5432' 2>/dev/null; then fail "the fetcher reaches the database"; fi
c exec -T duh-fetcher bash -c 'exec 3<>/dev/tcp/duh-service/8080' || fail "the fetcher does not reach the service"
[ -z "$("$docker" inspect -f '{{range .Mounts}}{{.Type}} {{end}}' "$(c ps -q duh-fetcher)")" ] || fail "the fetcher has a volume"
ok "the fetcher is off at first, then runs, without a volume and without the database"

# -- an update that does not work
for i in converter fetcher; do "$docker" tag "$images-$i:$new" "$images-$i:$name-sick"; done
for i in service backup; do
  from="$([ $i = backup ] || echo 'HEALTHCHECK --interval=1s --timeout=1s --retries=2 --start-period=1s CMD false')"
  printf 'FROM %s-%s:%s\n%s\n' "$images" $i "$new" "$from" | "$docker" build -q -t "$images-$i:$name-sick" - >/dev/null
done
code=0; update "$name-sick" "$tmp/files-new" || code=$?
[ $code = 1 ] && grep -q "$new runs again" "$log" || fail "no way back from an image that is never healthy ($code): $(cat "$log")"
[ "$(says)" = "$new" ] || fail "after the way back the service is $(says)"
back "$tmp/files/large.bin"
ok "an image that is never healthy goes back to $new"
