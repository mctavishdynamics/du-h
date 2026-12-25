# Trash View

## Description

The trash of a vault, with the remaining days of each item and the actions of [Trash](../catalog/Trash.md#trash).

## Entry

Opened from its tab.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- Each trashed item with its original location, trash date and days left, and whether independent backups still hold it.
- The size of each item and of the whole trash.
- It is laid out as the file browser, with one column, the preview above it where the client still holds one, and the details with the actions. Nothing can be added while it is open.

## Actions

- Put back, which returns an item to the folder that held it and names that folder, and Delete forever, which purges, with explicit confirmation. A purge takes the item only as the confirmation showed it. When it was restored meanwhile, also on another device, nothing is purged and the view says so.
- When the folder that held an item is gone, a restore moves nothing by itself. The view says so and offers the top of the vault, in the browser also another folder, and only the items without their folder go there. When the name is taken, it offers to keep both, as [CollisionDialog](./CollisionDialog.md#collision-dialog) describes.
- Both for several selected items, and Empty trash, each as one signed revision with one confirmation that says count and size.
- A cleanup that the owner starts first lists what it purges and how much storage it frees, and changes nothing before the confirmation.
- The command line purges what is in the trash. An item in use needs a flag of its own, and the answer names what was purged.

## States

```
empty: Trash is empty.
offline: Cached; restore and purge disabled.
failed: The error with retry.
```
