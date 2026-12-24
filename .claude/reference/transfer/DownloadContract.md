# Download Contract

## Description

How a client downloads one version to local disk so that a partial file never looks complete and an existing file is never lost.

## Steps

- Pin the immutable version and authenticate its manifest before scheduling anything.
- Check free space for the original size and show the requirement. A folder is refused before anything is queued when all of it does not fit beside the downloads that still write to the same disk.
- Fetch ciphertext ranges concurrently, authenticate each segment and check its plaintext digest.
- Write verified plaintext at its offset into a private temporary file in the destination folder, sync it, and only then record the range as durable in the [TransferJournal](./TransferJournal.md#transfer-journal).
- Read the whole file in order, check the whole-file digest, set the modification time of the source, then rename it to the final name without replacing any existing entry, and sync the folder. This also works on file systems without hard links.
- Record completion in the journal.

## Names

Destination names follow [RestoreNames](../names/RestoreNames.md#restore-names), for one file as in a folder. A name in the vault that would lead out of the chosen folder is refused.

## Cancellation

- A download can be canceled in every state until the moment of the final rename.
- A canceled or failed download removes its temporary file. What a crash or a lock left is removed at the next unlock.

## Recovery

- After an interruption, ranges not recorded as durable are fetched again; recorded ranges whose verification is uncertain are checked again before use.
- After a crash between the rename and the journal update, a final file whose digest matches completes the job, also when the partial file is still beside it, which then goes. A file with another digest is a collision and is never overwritten.

## Failures

- A full disk blocks the job and keeps it resumable. When the user chooses another disk, copied ranges are verified before the new checkpoint is adopted.
- Invalid bytes from a replica quarantine that attempt; the client tries an independent source, records the incident, and repairs only from verified content. Without a valid source the job fails with the damaged ranges named.
- The service reads an object from the first target that has it. When every target answers, shows other objects of the vault and lacks this one, the object is missing and the job fails with that reason. A target that is away or shows nothing of the vault is waited for.
- One object that cannot be read holds up only its own job. Browsing and the other jobs go on.

## Playback

Sparse reads follow [SparseReads](../archive/SparseReads.md#sparse-reads).
