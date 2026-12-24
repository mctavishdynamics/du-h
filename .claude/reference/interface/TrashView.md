# Trash View

## Description

The trash of a vault, with the remaining days of each item and the actions of [Trash](../catalog/Trash.md#trash).

## Entry

Opened from the sidebar.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- Each trashed item with its original location, trash date and days left, and whether independent backups still hold it.

## Actions

- Restore, and purge with explicit confirmation. When the original folder is gone, the view offers the root of the vault; when the name is taken, it offers to keep both through the [CollisionDialog](./CollisionDialog.md#collision-dialog).

## States

```
empty: Trash is empty.
offline: Cached; restore and purge disabled.
failed: The error with retry.
```
