#!/bin/sh
# Takes the finished work of an area into the branch of the main checkout,
# makes the generated reference again and closes the items that it proves.
#   review/merge.sh AREA
set -e
cd "$(dirname "$0")/.."
area="$1"
[ -n "$area" ]
[ -z "$(git -C "target/work/$area" status --porcelain -uno)" ] || { echo "$area has changes that are not committed"; exit 1; }
[ -z "$(git status --porcelain -uno)" ] || { echo "the main checkout has changes that are not committed"; exit 1; }
trailer="Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>"
# After a conflict that was resolved and committed by hand, this does nothing.
git merge --no-ff --no-edit -m "Merge the work on the review: $area" -m "$trailer" "review/$area"
piton build | tail -1
piton check | tail -1
results="target/work/$area-results.txt"
python3 review/ledger.py apply "$results"
mv "$results" "review/results/$(date +%m%d-%H%M)-$area.txt"
git add -u
git add review CLAUDE.md .claude/reference
git commit -q -m "Review: close what $area proved, and make the reference again" -m "$trailer"
git -C "target/work/$area" merge -q --ff-only "$(git branch --show-current)"
python3 review/ledger.py status | head -1
