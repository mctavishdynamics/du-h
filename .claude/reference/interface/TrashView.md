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

- Restore, and delete for good, which purges, with explicit confirmation. A purge takes the item only as the confirmation showed it. When it was restored meanwhile, also on another device, nothing is purged and the view says so.
- The command line purges what is in the trash. An item in use needs a flag of its own, and the answer names what was purged.

## States

```
empty: Trash is empty.
offline: Cached; restore and purge disabled.
failed: The error with retry.
```
