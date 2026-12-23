# How an item of the review is worked off

You own one **area** of the list. Your brief names it, your working copy `target/work/<area>` (a git worktree on the
branch `review/<area>`) and nothing else is yours. The other areas are worked on at the same time in their own copies.

## The loop
1. `python3 review/ledger.py list <area>` prints the open items in working order. An item that needs one that you
   closed in this run is ready too. `python3 review/ledger.py show ID` prints it, with the duplicates that it covers.
2. Check the finding in the code first. If it does not hold, or no longer holds, note it as `wrong` with the reason.
3. If behaviour changes, change the specification in `spec/` first (`piton check` must find no problem; the skill
   `.claude/skills/piton-fluency/SKILL.md` explains the language). CLAUDE.md holds the invariants. Do not commit what
   `piton build` generates (`.claude/reference`, CLAUDE.md): that is made again when branches are merged.
4. Fix the cause. Follow the recommended fix unless you find a better one; then say so in the proof. Where there is a
   choice, make it. Meet "Done when".
5. Prove it: a test that fails without the fix, wherever one is possible. Run the tests that the change can touch.
6. Commit (one item, or a few that are one change). Message: what is different now, in plain words, then the ids, then
   `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.
7. Append a line to your results file: `fixed ID COMMIT how it was proved` or `wrong ID - why it does not hold`.
   Never claim a test that you did not run. An item that is partly done is not fixed: leave it out and describe it.

Go on until your area has no ready item, or until you have closed about 15 items or your context is over half full.
Finish what you began; a later worker takes the rest. Quality counts, not the number.

## Limits
- Work only in your own copy. Do not edit `review/`, do not touch the main checkout, other branches or their copies. Do not push,
  deploy, use ssh, or contact du-h.com, id.du-h.com or any live server. Do not open `buckets`, `deploy/secrets` or .env.
- A real vault with real files exists. Stored records, databases, key stores and journals of the present version
  must keep working after an update: every new form needs a path from the old one, and a test for that.
- Stay in the files of your area. If an item needs a small change elsewhere, make it and name it in your report. If it needs a
  larger one, leave the item open and say exactly what the other area must provide.
- Areas: **service** crates/drive-service/src, crates/drive-protocol, database schema. **ops** deploy/, crates/xtask, scripts/, CI,
  root documents, cutting the spec. **readers** crates/drive-archive, crates/drive-recover, readers/go, fixtures, docs/ARCHIVE-FORMAT.md.
  **keys** crates/drive-client, drive-writer, drive-remote, drive-web. **daemon** crates/drive-daemon. **web** web/app. **desktop** desktop/.
- Keep the six evidence symbols as they are. Text for people is short, plain and true.
- Install nothing system-wide and never use nix. New dependencies only when they are needed and well kept.
- Never include the owner's name, address or host names in code, tests or requests to outside services.
- Do not start further agents. Stop only processes that you started, by PID. Leave docker containers alone.

## The machine is shared
- Your scripts and temporary files go to `<your copy>/target/tmp-work/`, never to a shared folder: others use the same names.
- In each shell: `cd` to your copy, then `. ./work-env.sh` (tools, test database, low priority, small builds).
- Do not run the whole suite. Use `cargo test -p ... --test ...` or `JOBS=2 scripts/test-parallel.sh name...`. Put checks that do not
  depend on each other side by side, and keep a command under about two minutes where that gives a sound answer.
- Desktop build: `cd desktop && LIBRARY_PATH=$DUH/target/tools/pkg/libxkbcommon-x11/usr/lib CARGO_TARGET_DIR=<your copy>/target/desktop cargo build`.
- Web: `npx tsc --noEmit -p .` and `npm run build` in web/app; `sh web/build.sh` when crates/drive-web or below changed.
- Before you finish: `cargo fmt` (not in desktop/), and clippy with `-D warnings` for the crates that you changed.

## Report
At most 25 lines: which ids are closed, what you left and why, changes outside your area, what other areas must know (new operations,
changed forms of data), and checks that you did not run.
