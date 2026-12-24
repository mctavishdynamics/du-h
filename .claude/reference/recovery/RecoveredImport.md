# Recovered Import

## Description

How the desktop daemon brings the content of an old vault, read with its kit from its storage, into a new and empty vault with the version history.

## Needs

- The [RecoveryKit](../keys/RecoveryKit.md#recovery-kit) of the old vault, and one or more copies of its
- storage: a folder, or a bucket with credentials to read. The daemon
- opens them with the library of the [RecoveryReader](./RecoveryReader.md#recovery-reader), by the same rules, and only reads them.
- An owner device of the new vault. The import can start before that vault exists on the computer: the daemon reads the old archive and says what it holds, waits, and goes on when the new vault is created here.

## Brings

- The folders with their names and times, and each current and retained version of each file, the oldest revision first. Every version goes through the normal [UploadContract](../transfer/UploadContract.md#upload-contract) with a new key and new identifiers. It is decrypted and encrypted in memory, segment by segment, and no plaintext is written to the disk.
- The content is checked against the digests of the old manifest before a version is committed.
- The version that was current in the old vault is current in the new one, also when it is not the newest.
- The modified time of each file, in its manifest as always.
- No key, grant, device, share or signed record of the old vault. Its trash is left out, and the answer says how many items that are.

## Record

- The archive format has no field for the time at which a version was committed in another vault. An ordinary encrypted file with the system flag in the hidden system folder of the [Vault](../catalog/Vault.md#vault) holds it: for each imported version its new and old identifier, its old revision and its time there, and the old and new identifier of each folder and file. It uses the existing operations, so every reader that ever shipped accepts it and leaves it out of a restore.
- A client labels a version as imported, with its original time, when this file names it. It counts only when a device that managed the vault made its current version the current one. Without it the versions stay as they are and only the label is missing.
- It is written before the first folder and version, with all identifiers that the import will use.
- An import of a vault that holds such a file itself keeps the times from there.

## Interruption

- An old version whose new identifier is in the catalog is done. That is decided by the history and never by a note of this computer, so that an interruption at any moment, also between a commit and its answer, makes no duplicate.
- The daemon journals its request and, by old version, the segments that the service confirmed. After a restart it sends only the others.
- The passphrase of a protected kit and the keys of the old vault are never on the disk. After a lock or a restart the daemon reads the kit again from its file, and asks for the passphrase when it has one.
- An import that began before there is a vault here is kept in a private file without any key. After a restart it goes on by itself, or asks for the passphrase of the kit or the credentials of the bucket.
- A canceled import keeps what is in the new vault. The same import can be started again there and brings what is missing.

## Other Devices

- The new vault may change while the import runs. A name that is taken gets a number. A folder or file that somebody renamed or moved is followed, and one that was deleted for good is not made again.
- A version that a person added or made current meanwhile stays the current one, and the older ones go below it.

## Problems

- A version that is missing or damaged in every copy is left out and named with its path and revision, and with the words that an earlier state is the current one when it was the current version. The import goes on.
- What the reader found out about the history, such as a missing revision, is part of the answer before the import begins.
- Storage or a service that does not answer is no problem of a version: the import waits and tries again.
- An import into a vault that holds something else, or into the old vault itself, is refused.

## States

```
reading: The old archive is opened and verified.
checked: Only a look was asked for; resume starts the import.
waitingForVault: No vault is open on this computer yet.
importing: Versions are on their way.
paused: By the person.
waitingForNetwork: The storage or the service does not answer.
needsPassphrase: The kit is protected, and the daemon was locked or started.
needsKeys: The daemon was started before there was a vault, and the credentials of the bucket are missing.
locked: The vault is locked.
blocked: The person has to do something, which the reason says.
complete: All is done, except for what the problems name.
canceled: By the person.
```

## Interface

- One import at a time, apart from the list of jobs. [DaemonIpc](../protocol/DaemonIpc.md#daemon-ipc) has the operations to start or only check, to ask for its state, to pause, resume and cancel. All answer with the state, what the old vault holds, the versions and bytes that are done of all, the speed, and the problems in pages. They name the places of the storage, and never their credentials.
