#!/bin/sh
# Regenerates the reader fixtures: the native writer's cases, then the
# browser writer's. The target directory must not exist.
#
#   scripts/make-fixtures.sh [dir]     (default: fixtures)
set -e
cd "$(dirname "$0")/.."
dir="${1:-fixtures}"
if [ -e "$dir" ]; then
  echo "$dir exists; move it away first" >&2
  exit 2
fi
cargo build -q -p drive-writer --bin drive-fixtures
web/build.sh -q
target/debug/drive-fixtures "$dir"
node web/browser-fixtures.mjs "$dir"
