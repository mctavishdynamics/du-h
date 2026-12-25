#!/usr/bin/env bash
# Unpacks a package of the desktop app in a new folder and starts what is in
# it, away from the source: each program answers, a daemon runs and is found,
# and the window stays open for some seconds.
#
#   scripts/try-package.sh <package>
set -euo pipefail
package="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
work="$(mktemp -d)"
exe= started=()
end() {
  code=$?
  for p in ${started[@]+"${started[@]}"}; do kill "$p" 2>/dev/null || true; done
  if [ $code != 0 ]; then tail -n 40 "$work"/*.log 2>/dev/null || true; fi
  exit $code
}
trap end EXIT
mkdir "$work/new"
case "$package" in
  *.tar.gz) tar -xzf "$package" -C "$work/new" ;;
  *macos*.zip) ditto -x -k "$package" "$work/new" ;;
  *) 7z x "$package" -o"$work/new" >/dev/null; exe=.exe ;;
esac
at="$(echo "$work"/new/*)"
[ -s "$at/THIRD-PARTY.txt" ] || { echo "the package has no licences of the libraries" >&2; exit 1; }
[ ! -d "$at/Drive.app" ] || at="$at/Drive.app/Contents/MacOS"
cd "$work"
# A home of its own: nothing of the person who runs this is touched.
export DRIVE_HOME="$work/home"
if [ -n "$exe" ]; then DRIVE_HOME="$(cygpath -w "$DRIVE_HOME")"; fi
"$at/drive$exe" --version
"$at/drive-recover$exe" --help >/dev/null
"$at/drive$exe" daemon >daemon.log 2>&1 &
started+=($!)
for _ in $(seq 60); do "$at/drive$exe" status >status.log 2>&1 && break; sleep 0.5; done
"$at/drive$exe" status
"$at/drive-desktop$exe" >window.log 2>&1 &
window=$!
started+=($window)
for _ in $(seq 15); do
  kill -0 $window 2>/dev/null || { echo "the window ended by itself" >&2; exit 1; }
  sleep 1
done
echo "the package works: the programs answer and the window stays open"
