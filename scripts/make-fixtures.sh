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
# Not the module of the web app: this one can write a vault in memory.
wasm="target/wasm-fixtures/wasm32-unknown-unknown/release/drive_web.wasm"
cargo build -q -p drive-web --release --features fixtures \
  --target wasm32-unknown-unknown --target-dir target/wasm-fixtures
target/debug/drive-fixtures "$dir"
node web/browser-fixtures.mjs "$dir" "$wasm"
