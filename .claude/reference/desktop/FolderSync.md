# Folder Sync

## Description

Keeps a local folder and a folder of the vault the same, in both directions, while the vault is unlocked. It compares what both sides are with what they last agreed on, and never decides from a log of events, so a crash at any step leads to the same result.

## Commands

- `drive sync add <local folder> <vault folder>` begins one. The vault folder is made when it is missing. Both sides may hold files already: they are merged, and nothing is deleted by it.
- `drive sync list`, `status`, `pause`, `resume` and `remove`. Removing one ends the comparison and leaves the files of both sides.
- `drive sync approve` and `keep` answer a question about deletions, and `rejoin` begins again after the local folder was replaced. The settings of the window do the same.

## Comparison

- For each file and folder the daemon keeps the last agreed state: the identity in the vault, its place and version, and the digest and the file identity of the local copy. The list is sealed for the device.
- A change on one side is carried to the other. Equal contents on both sides are an agreement, wherever they came from.
- When both sides changed a file, both stay. The version of the vault keeps the name, and the local one gets a conflict name and is uploaded as a file of its own.
- A change wins over a deletion: the file comes back.
- A rename or a move is recognised by the identity of the file on this computer or in the vault, and moves the file on the other side with its history. When another file took the old name meanwhile, the history stays with the name.
- When both sides moved the same entry, the place in the vault holds.
- Entries that wait for each other's names get a name that ends with `(moving …)` for a moment.
- A folder counts as the same on both sides only when nothing is left to carry, or when what is left is named in the status.

## Watching

- Changes of the local folder are noticed at once and handled when the folder rested for two seconds, or after thirty at the latest. A full comparison runs at the start and every ten minutes, because a watch can miss events.
- A file is uploaded only after it rested for three seconds and when no program has it open for writing. The upload is an ordinary one with the [UploadContract](../transfer/UploadContract.md#upload-contract) and the [SourceConsistency](../transfer/SourceConsistency.md#source-consistency): a file that changes meanwhile is not published and is compared again.
- An upload that the person cancels is not tried again until the file changes.
- A download is checked against the authenticated version, written beside, and put in place in one step. When a program changed the old file at that moment, that file stays under a conflict name.

## Deletions

- The local folder holds a marker file, and the daemon keeps the identity of the folder and of its file system. When the marker is missing or anything of it differs, such as after an unmount or a new disk, synchronization stops. Nothing is deleted, uploaded or downloaded until that folder is back, or the person says rejoin, which forgets the last agreed state and merges both sides.
- When the vault folder is gone or in the trash, synchronization stops and the local files stay.
- When the daemon cannot read or write what it keeps about the folder, synchronization stops and tries again by itself after a short time. An answer that could not be kept is asked for again.
- A folder that cannot be read, or that another file system covers, is unknown and not empty.
- A missing entry counts as deleted when it is still missing after the time of rest.
- More than 100 deleted files within an hour, or more than a quarter of all with at least 10 of them, are a question for the person. Everything else goes on meanwhile. The approval covers exactly the files that were named. Keep brings them back on the side that lost them.
- A deletion in the vault is a move to its trash. A deletion here is a move to the trash of the desktop, or to a folder `.drive-removed` in the synced folder when the trash is on another file system. On Windows it is always that folder. Nothing is unlinked.

## Shared Folders

- A synchronization belongs to the vault that it was made for: the own one or a shared folder of [TeamSharing](../sharing/TeamSharing.md#team-sharing). A request that names another vault is refused and says where it belongs. The access to a vault ends its synchronizations, and the local files stay.
- A person who may only read a shared folder is refused one, with the reason, and is shown the mount instead.
- Before the first one that uploads into a shared folder the person reads that the recovery key of the owner covers it.
- No two folders of this computer that are synchronized or mounted lie in or around each other, also when they belong to different vaults.

## Rollback

- Every comparison needs a history that continues the one that it saw last, as [HistoryVerification](../publication/HistoryVerification.md#history-verification) verifies it. With an older or another one it stops and changes nothing.

## Boundaries

- Every local step starts from the opened folder and follows no symbolic link. An entry whose name breaks a rule of [NodeNames](../names/NodeNames.md#node-names), or that this file system cannot tell from its neighbour or cannot hold, such as one that Windows reserves, is named in the status and left alone, on both sides.
- Symbolic links and special files are not synchronized and are named in the status.
- A synced folder cannot lie in or around another one, on either side, nor in or around the [VaultMount](./VaultMount.md#vault-mount), the files of the daemon or the trash.
- Temporary files of the system and of common programs are ignored, and each synchronization can have patterns of its own. An entry that begins to be ignored stays on both sides.

## Lock

A lock stops the comparison after the present step, as [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock) says of all work. The files of a synced folder are plaintext on this computer and stay there.

## Limits

- Linux and Windows. macOS refuses it until it ran there, as [DesktopPlatforms](./DesktopPlatforms.md#desktop-platforms) states.
- Contents and times of files are synchronized, and modes, owners and extended attributes are not.
- When this device is removed from the vault, the local files stay.
- A download that is cut off begins again. Downloads are not in the list of transfers and not under its speed limit; the status of the folder names them only as work.
