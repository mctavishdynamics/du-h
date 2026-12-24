# Collision Dialog

## Description

The dialog that resolves name collisions of uploads, moves, renames and restores from trash, one at a time or for a whole batch.

## Entry

An operation produced a name whose collision key under [NodeNames](../names/NodeNames.md#node-names) equals a sibling's.

## Rules

- What the same operation could not take, such as links, is named after the last collision.
- Nothing is chosen by default for a batch; the dialog waits.
- Files of the batch whose names are free do not wait for an answer. The dialog shows over whatever surface the owner looks at.
- Closing the dialog, as with Escape, skips the file it asks about and no other. What was skipped is said at the end.
- An incoming file with the name, size and modified time of the file in the vault counts as the same: it is left out without a question, and the count of such files is said.
- A move asks before anything moves, offers skip and keep both, and is one signed revision for all items together.
- For downloads and restores, the destination collision policy plays this role and never overwrites without an explicit choice.

## Shows

- Both items with their names, sizes, modified times and evidence.
- Whether the names are identical or only fold alike.

## Actions

```
skip: Leaves the existing item and drops the incoming one.
keepBoth: Keeps both. Names that differ in bytes stay exact and get the similar names marker; identical names get a space and a number in brackets before the extension.
newVersion: Adds the incoming file as a new version of the existing file. Not offered for folders.
cancelTheRest: Drops every incoming item that is not decided yet, as Escape does, and then names them.
applyToAll: Applies the choice to the rest of the batch, explicitly.
```

## States

```
failed: When the destination changed again while the dialog was open, it refreshes and asks again.
```
