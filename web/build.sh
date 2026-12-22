#!/bin/sh
# Builds the browser module of the client core into
# target/wasm/wasm32-unknown-unknown/release/drive_web.wasm and copies it
# next to the page as web/drive_web.wasm.
# Needs the wasm32-unknown-unknown target: rustup target add wasm32-unknown-unknown
set -e
cd "$(dirname "$0")/.."
cargo build -p drive-web --release --target wasm32-unknown-unknown --target-dir target/wasm "$@"
cp target/wasm/wasm32-unknown-unknown/release/drive_web.wasm web/drive_web.wasm
