# Trash

## Description

Deletion moves nodes to trash first. Trash keeps the node, its versions and its original place until restore, expiry or an explicit purge.

## Rules

- Moving to trash is a catalog revision; it removes the node from the live tree on every device at their next refresh.
- Restoring from trash returns the node to its original parent. When that parent is gone or a sibling now has a colliding name, the collision dialog decides: leave the item in the trash, or keep both, where the returning item gets a number in its name. Versions are not merged. The undo of a deletion keeps both without a question.
- Trash expires after the trash days of [RetentionDefaults](../storage/RetentionDefaults.md#retention-defaults), without a command where the daemon of an owner device runs. Expiry and purge both go through a signed deletion plan.
- The days count from the latest creation time in the chain up to and including the revision that moved the item to trash. The service refuses a revision whose creation time differs from its own clock by more than the skew that a signed request may have.
- The daily cleanup by itself never purges an item that this device has not seen in the trash at least a day before. The device keeps the verified head of an earlier day for this.
- A purge needs explicit confirmation that says it removes the version history, that independent backups keep their copies until their own retention ends, and that copies already held by others cannot be erased.
- The current version of a file is not purged by itself: another version becomes the current one first, or the whole file goes. A file that has no current version from an earlier time is named as left out when its folder is downloaded.
- The trash view distinguishes removed from the live tree, expired from managed history and retained on an independent backup.
