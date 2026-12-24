# Upload Contract

## Description

How a client uploads one file as a new version: fingerprint, read once, encrypt, send in parallel, confirm durably, reconcile after a restart and publish.

## Steps

```
queue: The [TransferJournal](./TransferJournal.md#transfer-journal) records the [TransferJob](./TransferJob.md#transfer-job) with its operation identifier, source path and identity, size, destination precondition, segment geometry, key references and priority. The destination is recorded by its folder identifier, so that a folder that is renamed or moved meanwhile still receives the file. The client reserves the destination and starts an [UploadSession](./UploadSession.md#upload-session).
read: The client reads the source once, in order, and computes the whole-file digest, the segment digests and the window hashes while it reads. It encrypts each segment as a [DataSegment](../archive/DataSegment.md#data-segment) before sending it and computes its ciphertext digest.
send: Segments go out on independent requests that complete in any order. A slow segment never blocks the scheduling of later ones.
confirm: A segment counts only after the service receipt. On a lost reply the client queries the receipt by object identity before resending.
reconcile: After a restart the client compares its journal with the receipts and checks the source through [SourceConsistency](./SourceConsistency.md#source-consistency). Confirmed segments are never sent again.
publish: The client checks that the destination exists and takes the name, then coverage, lengths and order, writes the [VersionManifest](../archive/VersionManifest.md#version-manifest) with the final digest and envelopes, and follows [Publication](../publication/Publication.md#publication).
```

## Staging

- The client keeps sealed ciphertext of unconfirmed segments in a bounded encrypted spool on disk, so an uncertain send can resend identical bytes. It never keeps a second plaintext copy.
- After a restart it rebuilds the hash state by reading the source again from disk, without any network transfer.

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
- A destination that changed since the reservation goes to the collision dialog; nothing overwrites a newer file silently.
