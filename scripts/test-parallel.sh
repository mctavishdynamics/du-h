#!/bin/sh
# Runs every Rust test binary of the workspace, several at a time. It
# builds once, then starts the binaries from their package folders as cargo
# does. JOBS sets how many run at once. Any arguments select binaries by
# name. The result of each is one line; a failure prints its output. A test
# that lacks what it needs fails. With DRIVE_TEST_ALLOW_SKIP=1 it is left out,
# and the end names it.
#
# The desktop window is a workspace of its own. Without arguments, or with
# one that names it, its own tests run first and it is built for the tests
# on a virtual display. These need Xvfb, FFmpeg and xdotool (or
# DRIVE_TEST_XDOTOOL); DRIVE_SKIP_DESKTOP=1 leaves the window out.
set -e
cd "$(dirname "$0")/.."
cpus="$(nproc 2>/dev/null || echo 4)"
jobs="${JOBS:-$((cpus / 2 > 6 ? 6 : (cpus / 2 < 2 ? 2 : cpus / 2)))}"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
case "${DRIVE_SKIP_DESKTOP:-0} $*" in
  "0 " | "0 "*desktop*)
    : "${DRIVE_TEST_XDOTOOL:=$(command -v xdotool || true)}"
    for tool in Xvfb /usr/bin/ffmpeg "${DRIVE_TEST_XDOTOOL:-xdotool}"; do
      command -v "$tool" >/dev/null || {
        echo "the tests of the desktop window need $tool; DRIVE_SKIP_DESKTOP=1 leaves them out"; exit 1; }
    done
    window="${DRIVE_DESKTOP_TARGET:-$PWD/target/desktop}"
    echo "the window: its own tests, then the build"
    (cd desktop && CARGO_TARGET_DIR="$window" cargo test -q && CARGO_TARGET_DIR="$window" cargo build -q) || exit 1
    # Always the window that was just built, never an older one.
    DRIVE_TEST_DESKTOP="$window/debug/drive-desktop"
    export DRIVE_TEST_XDOTOOL DRIVE_TEST_DESKTOP
    ;;
esac
# The binaries that tests start as child processes.
cargo build -q --workspace --bins
cargo test -q --workspace --no-run --message-format json 2>"$out/build.log" >"$out/build.json" || {
  cat "$out/build.log"; exit 1; }
python3 - "$out/build.json" "$@" >"$out/list" <<'PY'
import json, os, sys
want = sys.argv[2:]
# The longest first, so that none of them starts last.
slow = ["web_app", "desktop_app", "drill", "conformance", "daemon", "media", "maintenance", "search", "playback"]
rows = []
for line in open(sys.argv[1]):
    m = json.loads(line)
    if m.get("reason") != "compiler-artifact" or not m.get("executable") or not m["profile"]["test"]:
        continue
    name = m["target"]["name"]
    if want and not any(w in name for w in want):
        continue
    rows.append((os.path.dirname(m["manifest_path"]), m["executable"], name))
rows.sort(key=lambda r: slow.index(r[2]) if r[2] in slow else len(slow))
for r in rows:
    print(*r, sep="\t")
PY
[ -s "$out/list" ] || { echo "no test binary matches"; exit 1; }
export out DRIVE_TEST_BINS_BUILT=1
tr '\t' '\n' <"$out/list" | xargs -d '\n' -n 3 -P "$jobs" sh -c '
  log="$out/$2.$$.log"; start=$(date +%s)
  if (cd "$0" && "$1" -q --show-output) >"$log" 2>&1; then r=ok; else r=FAIL; touch "$out/failed"; fi
  n=$(grep -o "[0-9]* passed" "$log" | head -1)
  echo "$r $2: ${n:-no result}, $(($(date +%s) - start)) s"
  sed -n "s/^skipped: /$2: /p" "$log" | sort | uniq -c >>"$out/skipped"
  [ "$r" = ok ] || cat "$log"
'
if [ -s "$out/skipped" ]; then
  echo "LEFT OUT, so these are not proved:"
  cat "$out/skipped"
  # Also a test that does not know the variable must not pass in silence.
  [ "${DRIVE_TEST_ALLOW_SKIP:-}" = 1 ] || touch "$out/failed"
fi
[ ! -e "$out/failed" ]
