# Collision Dialog

## Description

The dialog that resolves name collisions of uploads and restores from trash, one at a time or for several uploads together.

## Entry

An upload or a restore from trash would produce a name whose collision key under [NodeNames](../names/NodeNames.md#node-names) equals a sibling's. A rename or a move that collides opens no dialog; it is refused with a message that names both names.

## Rules

- Nothing is chosen by default for several uploads; the dialog waits.
- A download never opens it and never replaces an existing file. A restore of the reader follows its own collision policy.

## Shows

- Both items with their names, sizes, modified times and evidence.
- Whether the names are identical or only fold alike.

## Actions

```
skip: Leaves the existing item and drops the incoming one.
keepBoth: Keeps both. Names that differ in bytes stay exact and get the similar names marker; identical names get a space and a number in brackets before the extension.
newVersion: Adds the incoming file as a new version of the existing file. Not offered for folders and for restores from trash.
applyToAll: Applies the choice to the rest of the uploads, explicitly.
```

## States

```
failed: When the destination changed again while the dialog was open, it refreshes and asks again.
```
