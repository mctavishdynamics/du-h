#!/bin/sh
# Prepares deploy/ for a host: .env, the secret files and service.toml. It
# never replaces a file that exists.
#
#   ./setup.sh drive.example.org [age1... the public key of the backups]
set -eu
cd "$(dirname "$0")"
host="${1:-}"
case "$host" in
  "" | *[!A-Za-z0-9.-]*) echo "usage: ./setup.sh <host name> [backup public key]" >&2; exit 2 ;;
esac
case "${2:-}" in
  "" | age1*) ;;
  *) echo "the backup key starts with age1; never bring the private key here" >&2; exit 2 ;;
esac
make_file() { # <file> <mode>: writes standard input unless the file exists
  if [ -e "$1" ]; then echo "kept     $1"; cat >/dev/null; return; fi
  (umask 077; cat >"$1"); chmod "$2" "$1"; echo "created  $1"
}
random() { od -An -N32 -tx1 /dev/urandom | tr -d ' \n'; }

printf 'DRIVE_HOST=%s\nBACKUP_RECIPIENT=%s\n' "$host" "${2:-}" | make_file .env 644
# The containers run as users of their own and must read these. The folder
# keeps other users of this computer out.
random | make_file secrets/database-password 644
printf 'postgres://drive:%s@database/drive' "$(cat secrets/database-password)" | make_file secrets/database-url 644
printf 'change me' | make_file secrets/oidc-client-secret 644
chmod 700 secrets
sed "s/drive\.example\.org/$host/" service.toml.example | make_file service.toml 644

echo
grep -q "change me" secrets/oidc-client-secret && echo "To do: put the web client's secret into deploy/secrets/oidc-client-secret"
grep -q "id.example.org" service.toml && echo "To do: change the marked values of [identity] and [web] in deploy/service.toml"
grep -q "^BACKUP_RECIPIENT=age1" .env || echo "To do: backups are off until deploy/.env has BACKUP_RECIPIENT=age1..., see Backups in deploy/README.md"
echo "Then: docker compose -f deploy/compose.yaml up -d --build"
