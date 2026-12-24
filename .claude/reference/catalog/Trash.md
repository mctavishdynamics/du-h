# Trash

## Description

Deletion moves nodes to trash first. Trash keeps the node, its versions and its original place until restore, expiry or an explicit purge.

## Rules

- Moving to trash is a catalog revision; it removes the node from the live tree on every device at their next refresh.
- Restoring from trash returns the node to its original parent, or to the folder that the restore names.
- When that parent is gone, or a sibling now has a colliding name, the restore changes nothing and returns an error that says which of the two it is. The client then offers the vault root as the folder, or to keep both under a new name. A node never moves to another folder without that choice.
- Trash expires after the trash days of [RetentionDefaults](../storage/RetentionDefaults.md#retention-defaults). Expiry and purge both go through a signed deletion plan.
- The days left of a trashed node count from the revision that moved it to trash, upward to whole days, and are zero after the trash days.
- A purge needs explicit confirmation that says it removes the version history, that independent backups keep their copies until their own retention ends, and that copies already held by others cannot be erased.
- The trash view distinguishes removed from the live tree, expired from managed history and retained on an independent backup.
