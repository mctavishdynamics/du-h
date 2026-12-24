# Version History

## Description

The list of retained versions of one file, and the place to restore or download one.

## Entry

Opened from a file's preview panel or context menu.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- Each [FileVersion](../catalog/FileVersion.md#file-version) with its size, the device that wrote it, its revision and time, and its evidence strip; restored versions name the version they came from. A version of a [RecoveredImport](../recovery/RecoveredImport.md#recovered-import) says that it is imported and shows its original time.
- The current version is marked. The list runs from the newest version to the oldest.

## Actions

- Restore makes the version current through a new revision; the text says that history is kept.
- Download a version to a chosen destination, also the current one. The file of an earlier version has the revision in its name.
- Delete one old version for good, on an owner device, with the size that it frees and the words of a purge. The current version cannot go.

## States

```
empty: Only the current version exists.
partial: Older versions purged show as deleted for good.
offline: Cached list; restore disabled.
failed: The error with retry.
```
