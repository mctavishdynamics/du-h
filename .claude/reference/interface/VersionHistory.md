# Version History

## Description

The list of retained versions of one file, and the place to restore, download or compare one.

## Entry

Opened from a file's preview panel or context menu.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- Each [FileVersion](../catalog/FileVersion.md#file-version) with its size, the device that wrote it, its revision and time, and its evidence strip; restored versions name the version they came from.
- The list runs from the newest version to the oldest.
- A version that this browser read back in full and matched with its whole-file digest shows as verified.

## Actions

- Restore makes the version current through a new revision; the text says that history is kept.
- Download a version to a chosen destination.

## States

```
empty: Only the current version exists.
partial: Older versions purged show as purged.
offline: Cached list; restore disabled.
failed: The error with retry.
```
