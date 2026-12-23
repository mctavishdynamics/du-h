#!/bin/sh
# Prepares deploy/ for a host: .env, the secret files and service.toml. It
# never replaces a file that exists.
#
#   ./setup.sh drive.example.org
set -eu
cd "$(dirname "$0")"
host="${1:-}"
case "$host" in
  "" | *[!A-Za-z0-9.-]*) echo "usage: ./setup.sh <host name>" >&2; exit 2 ;;
esac
make_file() { # <file> <mode>: writes standard input unless the file exists
  if [ -e "$1" ]; then echo "kept     $1"; cat >/dev/null; return; fi
  (umask 077; cat >"$1"); chmod "$2" "$1"; echo "created  $1"
}
random() { od -An -N32 -tx1 /dev/urandom | tr -d ' \n'; }

printf 'DRIVE_HOST=%s\n' "$host" | make_file .env 644
random | make_file secrets/database-password 600
# The service runs as a user of its own and must read these two. The folder
# keeps other users of this computer out.
printf 'postgres://drive:%s@database/drive' "$(cat secrets/database-password)" | make_file secrets/database-url 644
printf 'change me' | make_file secrets/oidc-client-secret 644
chmod 700 secrets
sed "s/drive\.example\.org/$host/" service.toml.example | make_file service.toml 644

echo
grep -q "change me" secrets/oidc-client-secret && echo "To do: put the web client's secret into deploy/secrets/oidc-client-secret"
grep -q "id.example.org" service.toml && echo "To do: change the marked values of [identity] and [web] in deploy/service.toml"
echo "Then: docker compose -f deploy/compose.yaml up -d --build"
