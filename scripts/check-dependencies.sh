#!/bin/sh
# Looks for known problems in the libraries of the drive, in the databases of
# today: `rust` (both workspaces, by deny.toml), `web` and `go`. Without an
# argument all three. `rust` needs cargo-deny:
#
#   cargo install --locked cargo-deny
set -eu
cd "$(dirname "$0")/.."
for part in ${*:-rust web go}; do
  echo "== $part"
  case "$part" in
    rust)
      cargo deny --all-features check
      cargo deny --manifest-path desktop/Cargo.toml --config "$PWD/deny.toml" --all-features check
      ;;
    web) (cd web/app && npm audit) ;;
    go) (cd readers/go && go run golang.org/x/vuln/cmd/govulncheck@v1.11.0 ./...) ;;
    *) echo "usage: check-dependencies.sh [rust] [web] [go]" >&2; exit 2 ;;
  esac
done
