# Upload Contract

## Description

How a client uploads one file as a new version: fingerprint, read, encrypt, send in parallel, confirm durably, reconcile after a restart and publish.

## Steps

```
queue: The [TransferJournal](./TransferJournal.md#transfer-journal) records the [TransferJob](./TransferJob.md#transfer-job) with its operation identifier, source path and identity, size, destination precondition, segment geometry, key references and priority. The destination is recorded by its folder identifier, so that a folder that is renamed or moved meanwhile still receives the file. The precondition is what the destination name holds at that time, which is nothing or the current version of a file. The client starts an [UploadSession](./UploadSession.md#upload-session).
read: The client reads the source twice. The first pass reads each segment at its offset, computes its digest, encrypts it as a [DataSegment](../archive/DataSegment.md#data-segment) and computes its ciphertext digest before it is sent. When every segment has a receipt, the second pass reads the whole source in order, compares each segment with the digest of the first pass, and computes the whole-file digest and the window hashes for the manifest. A difference means that the source changed.
send: Segments go out on independent requests that complete in any order. A slow segment never blocks the scheduling of later ones.
confirm: A segment counts only after the service receipt. On a lost reply the client queries the receipt by object identity before resending.
reconcile: After a restart the client compares its journal with the receipts and checks the source through [SourceConsistency](./SourceConsistency.md#source-consistency). Confirmed segments are never sent again.
publish: The client checks that the destination exists and takes the name, then coverage, lengths and order, writes the [VersionManifest](../archive/VersionManifest.md#version-manifest) with the final digest and envelopes, and follows [Publication](../publication/Publication.md#publication).
```

## Staging

- The client keeps no spool of ciphertext on disk and no second plaintext copy. Sealed bytes of an unconfirmed segment stay in memory, bounded by the number of segments that move at once, so that an attempt whose reply was lost can resend identical bytes. In a browser this is the memory of the page.
- After a restart the sealed bytes are gone, and an unconfirmed segment is made again from the source as a new attempt. Confirmed segments are not sent again.
- One upload has one version key. It is made when the job first prepares, is kept in the device keystore of [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock) under the operation identifier, is used by every attempt and after every restart of that job, and is removed from the keystore when the job completes or is canceled.

## Retries

- Identical sealed bytes are safe to resend to the same object key.
- When sealed bytes were lost before confirmation, the attempt is retired and a new attempt gets a new object key and a fresh encryption operation. A late reply of the retired attempt never replaces a winner.
- When the account session ends during a transfer, the client renews it and goes on. Without a new one the job waits, says that the person must sign in again, and goes on by itself after the sign-in.

## Cancellation

- Before the signature, cancel fences the session and releases its reservation after outstanding writes settle. The cancel is answered at once, and the service hears of it as soon as it is reachable.
- After the signature was sent, the client first learns whether the commit was accepted. If it was, the version exists and the client offers to move it to trash; it never reports a cancellation.
- Cancel never deletes or changes an existing destination file.

## Rules

- A duplicate finalize after a lost reply returns the same version and its recovery status.
- A name that is taken when the job is queued blocks the job as a name collision, unless the person chose what to do with it. The person resumes it with a choice: to add a new version, to keep both under a new name, or to take another folder.
- A destination that another device changed since then becomes a sibling with the conflict name of [CatalogMutation](../catalog/CatalogMutation.md#catalog-mutation). Nothing supersedes a newer version silently.
