# Recovered Restore

## Description

How the desktop daemon restores a vault from its kit and its storage into a folder, for a person who does not use the command line of the reader.

## Needs

- The [RecoveryKit](../keys/RecoveryKit.md#recovery-kit) and one or more copies of the storage, given as for a [RecoveredImport](./RecoveredImport.md#recovered-import). No vault, service or account is needed, and a vault on this computer may stay locked.
- A destination that is new or empty. It is not inside a source, and no source is inside it.

## Same As The Reader

- The daemon runs the library of the [RecoveryReader](./RecoveryReader.md#recovery-reader) with the rules of [RestoreWriting](./RestoreWriting.md#restore-writing). The bytes, names and [ReaderOutcomes](./ReaderOutcomes.md#reader-outcomes) are those that the program gives for the same kit and sources, in its words.
- A saved head checkpoint shows a rollback, as in the reader.
- When the history has several branches, the daemon stops and lists each with its head, its time and the revision from which it differs. The person chooses one.

## Check

- A look comes first and writes nothing. It says what is there, how many files and bytes a restore would write, how much space is free at the destination, and what the reader found out.
- It names each file whose manifest does not open, or of which an object is in no source. For that it lists the objects and does not read them: damage inside of an object shows in the restore, and the answer says so.
- Until the restore begins, the look can be made again with a branch, a destination, or another choice about earlier versions and the trash.

## Interruption

- A pause, a lock or an end of the daemon leaves no file under its final name that is not whole. The same restore goes on where it was.
- The daemon keeps the places, the choices and the state in a private file, and no key: not those of the kit, nor its passphrase, nor the credentials of a bucket. After a restart it asks for what is missing.
- A lock drops what was opened. A kit without a passphrase is read again, and a protected one waits for its passphrase.
- When the destination of a restore that began is gone, such as a disk that is not connected, the daemon says so and makes no new folder in its place.
- A canceled restore keeps the files that are whole and removes the parts of others. A new restore needs another folder or an empty one.

## States

```
reading: The archive is opened and verified.
checked: The look is done; resume starts the restore.
needsBranch: The history has several branches; resume with one.
restoring: Files are written.
paused: By the person.
needsPassphrase: The kit is protected, and the daemon was locked or started.
needsKeys: The daemon was started, and the credentials of the bucket are missing.
waitingForStorage: A restore that began does not reach its source; the daemon tries again.
blocked: The person has to do something, which the reason says.
complete: Everything was restored.
incomplete: It ended with another outcome. Resume tries what is missing again.
canceled: By the person.
```

## Interface

- One restore at a time. [DaemonIpc](../protocol/DaemonIpc.md#daemon-ipc) has the operations to look or start, to ask for the state, to pause, resume and cancel. The answer has the files and bytes that are done of all, the speed, the outcome with its reasons, and what was not restored, in pages. It names the places of the storage, and never their credentials, so that a client can ask for those again.
