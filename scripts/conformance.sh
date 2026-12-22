#!/bin/sh
# The proof of a format, writer or reader change: every fixture case in the
# Rust reader, the browser reader and the Go reader.
set -e
cd "$(dirname "$0")/.."
echo "== Rust: unit, round-trip and reader conformance"
cargo test -q --workspace
echo "== Browser: the WebAssembly build of the client core"
web/build.sh -q
node web/reader-conformance.mjs fixtures
if command -v firefox >/dev/null; then web/firefox-selftest.sh; fi
echo "== Go: the independent second reader"
(cd readers/go && go vet ./... && go test ./...)
