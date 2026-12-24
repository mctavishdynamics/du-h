#!/bin/sh
# Prepares deploy/ for a host: .env, the secret files and service.toml. It
# never replaces a file that exists.
#
#   ./setup.sh drive.example.org [age1... the public key of the backups]
#
# For deploy/shared, beside a proxy that the server has already, it needs only
# itself and service.toml.example in the folder of the server:
#
#   ./setup.sh --shared drive.example.org id.example.org [age1...]
#   ./setup.sh --sign-in <name> <mail address>    # after the first start: makes
#                                # the owner and the two clients in Pocket ID
set -eu
cd "$(dirname "$0")"
usage() {
  echo "usage: ./setup.sh [--shared] <host name> [<host name of the sign-in, with --shared>] [backup public key]" >&2
  echo "       ./setup.sh --sign-in <user name> <mail address>" >&2
  exit 2
}
name() { case "$1" in "" | -* | *[!A-Za-z0-9.-]*) usage ;; esac; }
shared= id_host=
if [ "${1:-}" = --sign-in ]; then
  [ $# = 3 ] || usage
  case "$2$3" in *[!A-Za-z0-9.@_+-]*) echo "use letters, digits and . _ + - only" >&2; exit 2 ;; esac
  sign_in=yes
else
  sign_in=
  if [ "${1:-}" = --shared ]; then shared=yes; shift; fi
  host="${1:-}"
  name "$host"
  if [ -n "$shared" ]; then shift; id_host="${1:-}"; name "$id_host"; fi
  case "${2:-}" in
    "" | age1*) ;;
    *) echo "the backup key starts with age1; never bring the private key here" >&2; exit 2 ;;
  esac
fi
make_file() { # <file> <mode>: writes standard input unless the file exists
  if [ -e "$1" ]; then echo "kept     $1"; cat >/dev/null; return; fi
  (umask 077; cat >"$1"); chmod "$2" "$1"; echo "created  $1"
}
random() { od -An -N32 -tx1 /dev/urandom | tr -d ' \n'; }

# The containers run as users of their own and must read the secrets. The
# folder keeps other users of this computer out.
mkdir -p secrets
chmod 700 secrets

if [ -n "$sign_in" ]; then
  grep -q '^DRIVE_VERSION=none' .env && { echo "the drive did not start yet: deploy it first" >&2; exit 1; }
  # A key for this moment. Pocket ID forgets it when it starts again below.
  key="$(random)"
  # Killed while it still stops, it would not start again for half a minute.
  id_with() { docker compose stop -t 120 duh-id; POCKET_ID_BOOTSTRAP_KEY="$1" docker compose up -d --wait duh-id; }
  forget() { id_with ''; }
  trap forget EXIT
  id_with "$key"
  ask() { # <method> <path> [json]: the key does not show in the list of programs
    printf 'header = "X-API-KEY: %s"\n' "$key" |
      docker compose exec -T duh-service curl -sS --fail-with-body -K - -X "$1" -H 'Content-Type: application/json' "http://duh-id:1411/api/admin/$2" ${3:+-d "$3"}
  }
  there() { ask GET "$1" | grep -q "$2"; }
  said() { sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }
  drive="$(sed -n 's/^public_url = "\([^"]*\)".*/\1/p' service.toml)"
  if ask GET users | grep -q '"data":\[\]'; then
    owner="$(ask POST users "{\"username\":\"$2\",\"email\":\"$3\",\"firstName\":\"$2\",\"lastName\":\"\",\"displayName\":\"$2\",\"isAdmin\":true}" | sed -n 's/^{"id":"\([^"]*\)".*/\1/p')"
    [ -n "$owner" ] || { echo "Pocket ID did not make the user" >&2; exit 1; }
    sed "s/^owner_subject = \"[^\"]*\".*/owner_subject = \"$owner\"/" service.toml >service.toml.part
    chmod 644 service.toml.part
    mv service.toml.part service.toml
    echo "created  the user $2, the owner of the drive"
  else
    echo "kept     the users of Pocket ID"
  fi
  if there clients '"id":"drive-web"'; then echo "kept     the client drive-web"; else
    ask POST clients "{\"id\":\"drive-web\",\"name\":\"Drive\",\"callbackURLs\":[\"$drive/auth/callback\"],\"logoutCallbackURLs\":[],\"isPublic\":false,\"pkceEnabled\":true}" |
      said secret | tr -d '\n' >secrets/oidc-client-secret.part
    [ -s secrets/oidc-client-secret.part ] || { echo "Pocket ID made no secret for drive-web" >&2; exit 1; }
    chmod 644 secrets/oidc-client-secret.part
    mv secrets/oidc-client-secret.part secrets/oidc-client-secret
    echo "created  the client drive-web, with its secret in secrets/oidc-client-secret"
  fi
  if there clients '"id":"drive-desktop"'; then echo "kept     the client drive-desktop"; else
    ask POST clients '{"id":"drive-desktop","name":"Drive on a computer","callbackURLs":["http://127.0.0.1/callback"],"logoutCallbackURLs":[],"isPublic":true,"pkceEnabled":true}' >/dev/null
    echo "created  the client drive-desktop"
  fi
  trap - EXIT
  forget
  docker compose up -d --wait --force-recreate duh-service
  echo
  echo "When the proxy serves the host name of the sign-in, open this address once and make a passkey:"
  docker compose exec -T duh-id /app/pocket-id one-time-access-token "$2" | grep -o 'https://.*'
  echo "Within an hour; for a new one: docker compose exec duh-id /app/pocket-id one-time-access-token $2"
  exit
fi

if [ -n "$shared" ]; then
  if grep -qs '^name: drive$' compose.yaml; then echo "this folder has the other setup; use a folder of its own" >&2; exit 2; fi
  docker network inspect edge >/dev/null 2>&1 || { docker network create edge >/dev/null; echo "created  the Docker network edge"; }
  subnet="$(docker network inspect edge --format '{{range .IPAM.Config}}{{println .Subnet}}{{end}}' | grep -v : | head -1)"
  [ -n "$subnet" ] || { echo "the network edge has no IPv4 subnet" >&2; exit 1; }
  printf 'DRIVE_VERSION=none\nID_HOST=%s\nEDGE_SUBNET=%s\nBACKUP_RECIPIENT=%s\n' "$id_host" "$subnet" "${2:-}" | make_file .env 644
  if ! grep -qxF "EDGE_SUBNET=$subnet" .env; then echo "WARNING: the network edge has the addresses $subnet, and .env says something else" >&2; fi
  random | make_file secrets/database-password 644
  printf 'postgres://drive:%s@duh-database/drive' "$(cat secrets/database-password)" | make_file secrets/database-url 644
  printf 'change me' | make_file secrets/oidc-client-secret 644
  random | make_file secrets/pocket-id-key 644
  sed -e "s/drive\.example\.org/$host/" -e "s/id\.example\.org/$id_host/" -e 's/^audience = "drive" /audience = "drive-desktop" /' service.toml.example | make_file service.toml 644
  cat <<END

What remains, in this order:

  1. Copy secrets/pocket-id-key to where your recovery kit is: a backup of Pocket ID
     cannot be read without it.
  2. Backups: $(if grep -q '^BACKUP_RECIPIENT=age1' .env; then echo 'BACKUP_REMOTE in .env gives them a second place.'; else echo 'put BACKUP_RECIPIENT=age1... and BACKUP_REMOTE into .env.'; fi)
     deploy/shared/README.md says how.
  3. On the computer with the repository, start the drive for the first time:
       cargo xtask deploy <this server>:$PWD
  4. Here, make the owner and the clients in Pocket ID:
       ./setup.sh --sign-in <user name> <mail address>
  5. Join your proxy to the network edge and give it the two sites of deploy/shared/Caddyfile,
     for $host and $id_host. Not before step 4: the first visitor
     of an empty Pocket ID becomes its administrator.
  6. Open the address that step 4 printed, make a passkey, and then sign in at
     https://$host
  7. Alerts and a watcher outside: "Alerts" in deploy/shared/README.md.
END
  exit
fi

printf 'DRIVE_HOST=%s\nBACKUP_RECIPIENT=%s\n' "$host" "${2:-}" | make_file .env 644
random | make_file secrets/database-password 644
printf 'postgres://drive:%s@database/drive' "$(cat secrets/database-password)" | make_file secrets/database-url 644
printf 'change me' | make_file secrets/oidc-client-secret 644
sed "s/drive\.example\.org/$host/" service.toml.example | make_file service.toml 644

echo
grep -q "change me" secrets/oidc-client-secret && echo "To do: put the web client's secret into deploy/secrets/oidc-client-secret"
grep -q "id.example.org" service.toml && echo "To do: change the marked values of [identity] and [web] in deploy/service.toml"
grep -q "^BACKUP_RECIPIENT=age1" .env || echo "To do: backups are off until deploy/.env has BACKUP_RECIPIENT=age1..., see Backups in deploy/README.md"
echo "Then: docker compose -f deploy/compose.yaml up -d --build"
