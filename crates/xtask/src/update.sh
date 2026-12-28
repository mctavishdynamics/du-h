# `cargo xtask deploy` runs this on the server in the folder of deploy/shared,
# apart from the connection and with its output in .update.log: $1 the new
# version, $2 "update" or "prepare", $3 "no-way-back" when a version is allowed
# that the old one cannot follow, $4 the folder with the new files, $5
# "upgrade-database" when PostgreSQL may take its next major version. Whoever
# started it holds .update.lock for it.
#
# It ends with 0 when the new version runs, 1 when the version before runs
# (or nothing was changed), 3 when the drive is down, and 4 when a first
# installation did not start.
set -eu
# A connection that ends does not stop an update in the middle.
trap '' HUP PIPE

running() { docker compose config --services | grep -vE '^(id-)?backup$'; }
start() { docker compose up -d --quiet-pull --remove-orphans && docker compose up -d --wait --wait-timeout 150 $(running); }
version() {
  if grep -q '^DRIVE_VERSION=' .env; then sed "s/^DRIVE_VERSION=.*/DRIVE_VERSION=$1/" .env >.env.part
  else { cat .env; echo "DRIVE_VERSION=$1"; } >.env.part; fi
  chmod --reference=.env .env.part
  mv .env.part .env
}
# The schema version that a service makes and the oldest one that can work
# with it. A service from before this question knows version 1 alone.
# The images were called drive-service and drive-backup before they came from a
# registry.
images=ghcr.io/mctavishdynamics/
schema() {
  image="${images}drive-service:$1"
  docker image inspect "$image" >/dev/null 2>&1 || image="drive-service:$1"
  docker run --rm --pull never --network none --entrypoint drive-service "$image" schema 2>/dev/null || echo "1 only"
}
can_return() {
  before="$(schema "$old")" after="$(schema "$new")"
  case "$before" in
    *only) [ "${after% *}" = 1 ] ;;
    *) [ "${before% *}" -ge "${after#* }" ] ;;
  esac
}

down() { # <what happened>
  {
    echo
    echo "THE DRIVE IS DOWN: $1"
    docker compose ps --all --format 'table {{.Service}}\t{{.Status}}' || true
    echo "The last lines of the service:"
    docker compose logs --no-log-prefix --tail 20 duh-service || true
    echo
    echo "Try next, in $PWD on the server:"
    echo "  docker compose up -d                          # start it again"
    echo "  docker compose logs --tail 100 duh-service duh-database"
    [ -z "${2:-}" ] || echo "$2"
  } >&2
  exit 3
}

back() {
  echo "the new version is not healthy; its last lines:" >&2
  docker compose logs --no-log-prefix --tail 20 duh-service >&2 || true
  if [ -n "$oneway" ]; then
    down "$new did not become healthy, and $old cannot use the database any more" "$oneway"
  fi
  echo "going back to $old" >&2
  [ -z "$upgraded" ] || ./upgrade-database.sh back || true
  if cp -p .old/* . && version "$old" && start; then
    echo "$old runs again; the update to $new was undone" >&2
    exit 1
  fi
  down "neither $new nor $old became healthy"
}

# What runs, by its own word.
who() {
  docker compose exec -T duh-service curl -s http://127.0.0.1:8080/healthz 2>/dev/null | sed -n 's/.*"commit":"\([^"]*\)".*/\1/p'
}
confirm() {
  says="$(who || true)"
  if [ "$says" = "$new" ]; then echo "The service itself says that it is $new."
  else echo "WARNING: THE SERVICE SAYS THAT IT IS ${says:-of no known version}, and not $new."; fi
}

# A server that never ran the drive has no version to go back to.
first() {
  if start; then
    echo
    confirm
    echo "The drive runs for the first time. deploy/setup.sh said what comes next; see also deploy/shared/README.md."
    docker compose ps --format 'table {{.Service}}\t{{.Status}}'
    return
  fi
  {
    echo
    echo "THE DRIVE DID NOT START, and there is no version before to go back to."
    docker compose ps --all --format 'table {{.Service}}\t{{.Status}}' || true
    echo "The last lines of each container:"
    docker compose logs --tail 20 || true
    docker compose stop || true
    version none
    echo
    echo "Everything is stopped. Correct what the lines above name, in $PWD on the server, and deploy again."
  } >&2
  exit 4
}

main() {
  new="$1" mode="$2" files="$4" oneway= upgraded=
  # A lost connection leaves these.
  for f in .new-*; do [ "$f" = "$files" ] || rm -rf "$f"; done
  old="$(sed -n 's/^DRIVE_VERSION=//p' .env)"
  if [ "$mode" = prepare ]; then
    if [ -e compose.yaml ] && [ -n "$old" ] && [ -n "$(docker compose ps -q)" ]; then
      rm -rf "$files"
      echo "a drive runs in $PWD already; update it without --prepare" >&2
      exit 1
    fi
    mv "$files"/* . && rmdir "$files"
    version "$new"
    return
  fi
  if [ -z "$old" ]; then
    rm -rf "$files"
    echo "no DRIVE_VERSION in $PWD/.env; for a new server, deploy/setup.sh --shared writes that file" >&2
    exit 1
  fi
  if [ "$old" = none ]; then
    mv "$files"/* . && rmdir "$files"
    version "$new"
    first
    return
  fi
  if ! can_return; then
    if [ "$3" != no-way-back ]; then
      rm -rf "$files"
      echo "$new changes the database so that $old cannot use it afterwards. Nothing was changed." >&2
      echo "To update without a way back except a restore of the backup, add --no-way-back." >&2
      exit 1
    fi
    oneway="To return to $old, set DRIVE_VERSION=$old in .env and restore the database of before the update:
  ./restore.sh - '$(date -u '+%F %T+00')'     # with the backup key on standard input"
    echo "$oneway"
  fi
  want="$(sed -n 's/.*image: .*postgres:\([0-9]*\).*/\1/p' "$files/compose.yaml" | head -1)"
  have="$(docker compose exec -T duh-database cat /var/lib/postgresql/data/PG_VERSION 2>/dev/null </dev/null || true)"
  if [ -n "$have" ] && [ -n "$want" ] && [ "$have" != "$want" ]; then
    if [ "${5:-}" != upgrade-database ]; then
      rm -rf "$files"
      echo "$new brings PostgreSQL $want, and the database here has version $have. Nothing was changed." >&2
      echo "Add --upgrade-database to copy it into the new version. The drive is away meanwhile; the old one is kept." >&2
      exit 1
    fi
    upgraded=yes
  fi
  rm -rf .old && mkdir .old
  for f in compose.yaml seccomp.json restore.sh upgrade-database.sh; do if [ -e "$f" ]; then cp -p "$f" .old/; fi; done
  mv "$files"/* . && rmdir "$files"
  version "$new"
  if [ -n "$upgraded" ] && ! ./upgrade-database.sh; then upgraded=; back; fi
  start || back
  rm -rf .old
  # The version before stays for a return by hand; older ones go.
  for image in ${images}drive-service ${images}drive-backup ${images}drive-converter ${images}drive-fetcher drive-service drive-backup; do
    docker images --format '{{.Tag}}' "$image" | grep -xE '[0-9a-f]{7,40}' | grep -vxF -e "$new" -e "$old" | while read -r t; do
      docker rmi "$image:$t" >/dev/null || true
    done
  done
  docker compose ps --format 'table {{.Service}}\t{{.Status}}'
  confirm
  # A first round needs a moment. The update is good without it, the owner
  # is not.
  for i in 1 2 3 4 5 6; do
    if docker compose exec -T backup backup.sh healthy >/dev/null 2>&1 &&
      docker compose exec -T id-backup id.sh healthy >/dev/null 2>&1; then return; fi
    sleep 10
  done
  echo
  echo "WARNING: THE DATABASE OR THE SIGN-IN HAS NO GOOD BACKUP NOW. The last lines of the backups:"
  docker compose logs --tail 5 backup id-backup || true
}
# Read as a whole before it runs.
main "$@"
