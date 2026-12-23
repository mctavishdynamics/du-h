#!/bin/sh
# The whole drive on this computer, to try it out: http://localhost:8088,
# with a sign-in provider of its own. Only this computer can reach it. It
# keeps its data apart from a real installation.
#
#   ./try.sh          builds and starts it
#   ./try.sh down     stops it and keeps the data
set -eu
cd "$(dirname "$0")"
random() { od -An -N32 -tx1 /dev/urandom | tr -d ' \n'; }
mkdir -p try/secrets
if [ ! -e try/secrets/database-password ]; then
  random >try/secrets/database-password
  printf 'postgres://drive:%s@database/drive' "$(cat try/secrets/database-password)" >try/secrets/database-url
fi
export DRIVE_HOST=http://localhost:8088
compose() { docker compose -p drive-try -f compose.yaml -f try/compose.yaml "$@"; }
if [ $# -gt 0 ]; then compose "$@"; exit; fi
# The containers run as users of their own and must read these files, also
# where the umask keeps new files private.
chmod 755 try try/secrets
chmod 644 try/service.toml try/dex.yaml try/oidc-client-secret try/secrets/database-*
if ! compose up -d --build --wait; then
  echo
  echo "It did not start. The last lines of the service and the database:"
  compose logs --tail 15 service database
  exit 1
fi
cat <<'END'

The drive is at     http://localhost:8088
Sign in with        owner@example.org and the password: password
On the desktop use  drive sign-in --service http://localhost:8088

This is for trying it out. Do not keep files here that you cannot replace.
END
