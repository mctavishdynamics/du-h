# Download Contract

## Description

How a client downloads one version to local disk so that a partial file never looks complete and an existing file is never lost.

## Steps

- Pin the immutable version and authenticate its manifest before scheduling anything.
- Check free space for the original size and show the requirement. A folder is refused before anything is queued when all of it does not fit beside the downloads that still write to the same disk.
- Fetch the ciphertext segments concurrently, authenticate each one and check its plaintext digest.
- Write verified plaintext at its offset into a private temporary file in the destination folder, sync it, and only then record the range as durable in the [TransferJournal](./TransferJournal.md#transfer-journal).
- Read the whole file in order, check the whole-file digest, set the modification time of the source, then rename it to the final name without replacing any existing entry, and sync the folder. This also works on file systems without hard links.
- Record completion in the journal.

## Names

- Destination names follow [RestoreNames](../names/RestoreNames.md#restore-names), for one file as for a folder. The client probes the destination, gives a name that breaks its rules or collides with another name of the download a written name, and records it in the name map. A name map never replaces a file of the person.
- An existing file is never replaced. A name that is taken in the destination blocks the job as a name collision.
- A name in the vault that would lead out of the chosen folder is refused.

## Cancellation

- A download can be canceled in every state until the moment of the final rename.
- A canceled or failed download removes its temporary file. What a crash or a lock left is removed at the next unlock.

## Recovery

- After an interruption, ranges not recorded as durable are fetched again; recorded ranges whose verification is uncertain are checked again before use.
- After a crash between the rename and the journal update, a final file whose digest matches completes the job, also when the partial file is still beside it, which then goes. A file with another digest is a collision and is never overwritten.

## Failures

- A full disk blocks the job and keeps it resumable. When the user chooses another disk, copied ranges are verified before the new checkpoint is adopted.
- Invalid bytes are never written. The client asks for the same object again with the number of the next replica, as the operation readRange of [TransferProtocol](../protocol/TransferProtocol.md#transfer-protocol) states, and keeps the incident with its replica in the reason and the log of the job. When no replica gives valid bytes, the job fails with the damaged ranges named. When another replica is out of reach, the client keeps the incident, asks the first source again within the same bound, and then waits for the network with the damaged range in the reason.
- Without a replica number the service reads an object from the first target that has it. When every target answers, shows other objects of the vault and lacks this one, the object is missing and the job fails with that reason. A target that is away or shows nothing of the vault is waited for.
- One object that cannot be read holds up only its own job. Browsing and the other jobs go on.

## Browser

- A download in a browser goes to the download list of the browser, under the name of the version. The browser decides what happens when the name is taken. The client has no destination, collision policy, space check or temporary file of its own there.
- The whole-file digest is checked before the client reports the download as complete. A download that fails this check can leave a file in the list of the browser, and the client says that the file is not good.

## Playback

Sparse reads follow [SparseReads](../archive/SparseReads.md#sparse-reads).
