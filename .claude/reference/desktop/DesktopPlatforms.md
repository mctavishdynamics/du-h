# Desktop Platforms

## Description

What the daemon, the command line and the window ask of Linux, macOS and Windows. The rules of the drive are the same on each. Where a system cannot keep a rule, the function is off there and says so.

## Rules

- Everything that differs between the systems is in the crate `drive-system` or in a module for one system beside its caller. No other part asks on which system it runs.
- A function that a system lacks is refused with a sentence that names the system and what to do instead. Nothing is done halfway.
- Only the user of the computer reads and writes the files of the daemon. On Windows an access list that names this user alone, and takes over nothing from the folder above, does what the modes do on Unix.
- Nothing installs a driver or asks for the rights of an administrator.

## Local Interface

- The [DaemonIpc](../protocol/DaemonIpc.md#daemon-ipc) uses a Unix socket on Linux and macOS and a named pipe on Windows. The pipe takes no client from another computer, its access list names this user alone, and the first one of a name must be the one of the daemon.
- On each system the daemon asks who is at the other end and answers only the same user. The players of a file are checked in the same way.
- Windows cannot ask a program to end from outside. A daemon that is stopped there ends at once, as in a crash, after which every job goes on.

## Places

- `%LOCALAPPDATA%\Drive` on Windows. On macOS the state is in `~/Library/Application Support/Drive` and what lives as long as the session in `~/Library/Caches/Drive`. Linux follows the XDG folders.
- Where the folder of the session outlives the session, a lock by hand ends when the computer starts.

## Session

- The keystore is the Secret Service on Linux, the login Keychain on macOS and the Credential Manager on Windows. The rules of [LockAndUnlock.nativeDevice](../keys/LockAndUnlock.md#native-device) are the same for all.
- Windows tells of the screen lock by a message to its session, and macOS by a notification to all programs and by the state of its window server.
- `drive autostart on`, `off` and `status` set whether the daemon starts at a sign-in: through the entries of the user in the registry of Windows, and through an agent of launchd on macOS. On Linux the installed service does it, and the command says that.
- A notice is a balloon beside the clock on Windows, and a click on it opens the transfers. On macOS a click opens nothing.

## Decoders

- The sandbox of [DecoderIsolation](../media/DecoderIsolation.md#decoder-isolation) is bubblewrap on Linux. On Windows it is an app container without any capability, in a job with limits of memory, processor time and one process. On macOS it is `sandbox-exec` with a profile that first denies everything, with the limits of the kernel, and the daemon ends a decoder that uses too much memory.
- On macOS and Windows the daemon first starts its own program in the sandbox. It tries to read a file and a folder of the person, to write beside its folder, to reach this computer over the network and to start another program. Unless every one of these fails there is no decoder, and the computer makes no previews. A look that failed is repeated after a minute.
- Decoders are taken from the folders where the packages of the system put them, or from beside the program, and never from a search path.
- An encoder on a graphics chip is used on Linux only.

## Synchronizing

- [FolderSync](./FolderSync.md#folder-sync) works on Linux and Windows. On macOS it is built and refused until it ran on a real Mac, because it changes the files of a person. Whoever tries it there says so with a setting of the environment.
- On macOS only a folder on a disk with APFS is synchronized, because the older file system writes names in another way than it was told. A file that another program of this person has open waits, also when that program only reads.
- [VaultMount](./VaultMount.md#vault-mount) exists on Linux only.

## Recovery

- Both implementations of the [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader) run on all three systems.
