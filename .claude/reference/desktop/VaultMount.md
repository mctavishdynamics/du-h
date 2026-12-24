# Vault Mount

## Description

The vault as a folder of the computer, so that any program can open and save its files. The daemon serves it with FUSE on Linux. It is a way in for local programs and never a part of the live data path of the service.

## Commands

- `drive mount <dir>` shows the vault in an empty folder of the user, and does so again after each unlock. `drive unmount` ends it and forgets the folder. The settings of the window do the same.
- The mount uses /dev/fuse and the helper fusermount3 of the system. The daemon that the user service runs takes no new privilege, so it lets the service manager of the user start that helper, which hands the connection over.

## Access

- Only the user who owns the daemon reaches the mount. The options that let in other users, or root, are never set.
- The mount serves only while the vault is unlocked. A lock, the removal of the device and the end of the daemon first refuse every request, also for files that are open, and then detach the folder at once. A lock that follows the screen is a lock like every other one.
- The folder is mounted without device files and set-user-ID programs.
- A mount that a crash left dead is removed at the next start of the daemon.

## Shared Folders

- Each vault of the computer can have a mount of its own, also a shared folder of [TeamSharing](../sharing/TeamSharing.md#team-sharing). The mount belongs to the vault that it was made for, whichever one a client shows, and ends with the access to that vault.
- A person who may only read a shared folder gets a mount that the system refuses every write to.
- Before the first mount that can write into a shared folder the person reads that the recovery key of the owner covers it.

## Reading

- A program gets only bytes that were checked against the authenticated version. A range that does not verify is a read error.
- An open file stays the version that it was when it was opened, also when another device saves a newer one.
- The memory for segments and opened ranges is bounded and does not grow with the size of a file or the number of open files.
- A file that is not at hand while the service is away gives the error network unreachable, and folders and sizes stay visible.

## Writing

- What a program writes goes into a staging file of the daemon, which is encrypted from its first byte with a key of its own. That key is kept only sealed for the device. No plaintext of a write reaches a disk.
- A successful write survives a crash of the daemon. A successful fsync or close also survives a loss of power on this computer. Neither says that the vault has the file.
- Two seconds after the last program closed the file it becomes an ordinary upload with the [UploadContract](../transfer/UploadContract.md#upload-contract). The list of transfers shows it, and shows it as complete when the vault has it. Until then the mount shows what was written.
- A file that is written again while it is on its way is sent again from its new state. No version mixes two states. What is being published already ends first, so that the older state is never the newer version.
- A change of a file that has contents first copies them into the staging file. The staging file is removed when the vault has the version.
- When another device saved a newer version since the file was opened, both stay, and the later one becomes a file of its own with a conflict name.

## Names

- A new folder, a rename, a move and a deletion are one signed revision each, done when the call returns. A deletion goes to the trash of the vault.
- A file written under a temporary name and renamed over another one within those two seconds becomes a new version of that other file. When the temporary file is in the vault already, the replaced file goes to trash and the new one takes its name, in one revision.
- A file that is made and deleted before it is sent never reaches the vault.
- The mount shows every valid name exactly. An entry whose name breaks a rule of [NodeNames](../names/NodeNames.md#node-names) is not shown, and its folder cannot be deleted here. A new name that only looks like another in the folder is refused as one that exists.
- Symbolic links, hard links, special files, modes, owners and extended attributes are not stored. Making one is refused. A change of the mode or the owner of a file is accepted and has no effect, because many programs do it after each save.

## Failures

- While the service is away, creating, renaming, deleting and opening for writing fail with network unreachable. A file that was open already is still written and closed, and waits as an upload.
- When the vault has no room left, a write fails with quota exceeded. When the disk has no room for the staging file, it fails with no space. What the service refuses later waits as a blocked transfer with its reason, and its staging file stays.
- Only the person ends a waiting upload, by canceling it, which gives up what was written.

## Lock

- A lock keeps staging files that the vault does not have. They are sealed, so nothing has to be written or asked at that moment, and their uploads go on after the unlock as [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock) says.
- What a program wrote and had not closed when the mount ended counts as closed at that moment. The version before it stays in the history.
- The answer to a lock says how many files wait here.

## Limits

- Linux only.
- A program that keeps a file open for writing, such as a database, sends nothing until it closes the file.
