#!/bin/sh
# Builds the browser module of the client core into
# target/wasm/wasm32-unknown-unknown/release/drive_web.wasm and copies it to
# web/drive_web.wasm, where the web app and the fixture scripts take it.
# Needs the wasm32-unknown-unknown target: rustup target add wasm32-unknown-unknown
set -e
cd "$(dirname "$0")/.."
cargo build -p drive-web --release --target wasm32-unknown-unknown --target-dir target/wasm "$@"
cp target/wasm/wasm32-unknown-unknown/release/drive_web.wasm web/drive_web.wasm
