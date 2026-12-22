#!/bin/sh
# Runs the page's self-test (create, kit, verify, upload, read back) in a
# headless Firefox, and prints its result. Needs firefox and python3, and
# web/drive_web.wasm from web/build.sh.
set -e
cd "$(dirname "$0")"
port="${PORT:-8767}"
tmp="$(mktemp -d)"
trap 'kill "$server" "$browser" 2>/dev/null; rm -rf "$tmp"' EXIT
python3 -m http.server "$port" --bind 127.0.0.1 >"$tmp/http.log" 2>&1 &
server=$!
mkdir "$tmp/profile"
firefox --headless --no-remote --profile "$tmp/profile" \
  "http://127.0.0.1:$port/index.html?selftest" >/dev/null 2>&1 &
browser=$!
# Wait up to 30 seconds for the page to report.
i=0
while [ $i -lt 60 ] && ! grep -q 'selftest-result?' "$tmp/http.log"; do
  i=$((i + 1))
  python3 -c 'import time; time.sleep(0.5)'
done
result="$(grep -o 'selftest-result?[^ ]*' "$tmp/http.log" | head -1 | sed 's/^selftest-result?//' |
  python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')"
echo "${result:-SELFTEST FAIL no result}"
case "$result" in "SELFTEST PASS") exit 0 ;; *) exit 1 ;; esac
