#!/bin/sh
# Writes the licences of the libraries and fonts in the desktop packages, with
# cargo-about. Both workspaces are in it: the daemon and the window.
#
#   scripts/desktop-notices.sh <file>
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
list() { cargo about -L error generate --workspace -c deploy/licenses/desktop.toml -m "$1" -o "$2" deploy/licenses/about.hbs; }
list Cargo.toml "$work/programs"
list desktop/Cargo.toml "$work/window"
{
  cat "$work/programs"
  printf '\n\n== The window\n\n'
  cat "$work/window"
  for f in desktop/assets/*-LICENSE.txt; do
    printf '\n\n== Font %s\n\n' "$(basename "$f" -LICENSE.txt)"
    cat "$f"
  done
} >"$1"
