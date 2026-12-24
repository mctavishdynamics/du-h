#!/bin/sh
# The proof of a format, writer or reader change: every fixture case in the
# Rust reader, the browser reader and the Go reader. The three do not
# depend on each other and run at the same time. Then the Rust and the Go
# reader are compared on 500 archives with random damage.
cd "$(dirname "$0")/.." || exit 1
# The browser client is part of the Rust suite's end-to-end test.
if [ -d web/app/node_modules ]; then
  web/build.sh -q && (cd web/app && npm run --silent build) >/dev/null || exit 1
elif [ "${DRIVE_TEST_ALLOW_SKIP:-}" != 1 ]; then
  echo "web/app has no packages: run npm ci --ignore-scripts there, or set DRIVE_TEST_ALLOW_SKIP=1" >&2
  exit 1
fi
# A test waits for a state and never for a time, which is too short on a busy
# computer: `until`, `rounds` and `lasts` in tests/common do the waiting.
# Still to change, and then to leave this list:
later='web_app|web_flows|desktop_app|desktop_setup'
if grep -rn "thread::sleep\|[^a-z_]sleep(Dur" crates/*/tests --include='*.rs' | grep -v "/tests/common/" | grep -Ev "/tests/($later)\.rs:"; then
  echo "== a sleep stands in a test: use what tests/common has" >&2
  exit 1
fi
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
scripts/test-parallel.sh >"$tmp/rust" 2>&1 &
rust=$!
(cd readers/go && go vet ./... && go test -count=1 ./...) >"$tmp/go" 2>&1 &
go=$!
(
  set -e
  web/build.sh -q
  node web/reader-conformance.mjs fixtures
  node web/module-check.mjs fixtures/archives/browser-history/store/archive/bootstrap/*
) >"$tmp/browser" 2>&1 &
browser=$!
failed=0
show() {
  if wait "$2"; then echo "== $1: pass"; else echo "== $1: FAIL"; failed=1; fi
  cat "$tmp/$3"
}
show "Rust: unit, round-trip and reader conformance" $rust rust
show "Browser: the WebAssembly build of the client core" $browser browser
show "Go: the independent second reader" $go go
if scripts/reader-differential.py --runs 500; then
  echo "== Rust and Go on random damage: pass"
else
  echo "== Rust and Go on random damage: FAIL"
  failed=1
fi
exit $failed
