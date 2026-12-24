# Publication

## Description

How a change becomes part of history across PostgreSQL and object storage, which cannot commit together. The client-signed [CatalogRevision](../archive/CatalogRevision.md#catalog-revision) in a recovery root is the portable commit; PostgreSQL is its online index.

## Lifecycle

```
staged:
  record: Ciphertext and the encrypted [VersionManifest](../archive/VersionManifest.md#version-manifest) under fresh identifiers, with durable receipts of [UploadSession](../transfer/UploadSession.md#upload-session) in PostgreSQL.
  advancedBy: The uploading client.
  meaning: Nothing is visible and nothing is a restore point.
reserved:
  record: A reservation row in PostgreSQL with the vault, the predecessor revision and its digest, the referenced version identifiers, the operation, the device that asked and a short lifetime.
  advancedBy: The service, at the request of a writer that authenticated the current head. One reservation per vault is active at a time.
  meaning: The writer may sign. Data transfer never happens inside a reservation.
authorized:
  record: The signed final revision in the client journal, bound to the reservation, the predecessor, the operation, the scope and the manifest digests.
  advancedBy: The client, after checking the reservation against its verified head.
  meaning: Sending it is the point of no unilateral cancellation. The client signs no other revision on that predecessor until it learns the outcome.
accepted:
  record: One short PostgreSQL transaction that validates the reservation, accepts its single operation, stores the exact signed bytes and their digest, allocates the revision number and persists an export job.
  advancedBy: The service.
  meaning: Retries now finish this operation. No later change can pass an unresolved predecessor.
exported:
  record: The exact accepted bytes in every recovery root, read back and compared with their digest, after the exporter found every manifest that the revision names stored. The objects were checked against their receipts at the reservation, and the recovery envelopes travel inside the signed bytes.
  advancedBy: The exporter of the service, fenced by a lease epoch.
  meaning: The revision is authoritative for offline recovery.
visible:
  record: The advanced online index, the version marked visible and a durable receipt. Replication follows from the visible head and needs no job, and a client creates the jobs of derivatives.
  advancedBy: The service.
  meaning: Duplicate calls return the same receipt; the client checks the exported record and its predecessor.
```

## Crash Boundaries

- Before authorized, a crash leaves staged objects and at most a reservation that expires. Staging cleanup later removes the objects.
- Between authorized and accepted, the client resends the same signed bytes with the same operation identifier. If the reservation expired, the service rejects it and the client rebases with a new reservation; the rejected signature is never exported.
- Between accepted and exported, the export job resumes after restart and writes the identical bytes. The client shows Saving recovery record.
- Between exported and visible, the storage record wins. On restart the service reads the recovery root by identity and digest, and advances the online index to every valid exported revision before it accepts a write.
- An uncertain write to storage is reconciled by object identity and digest, never by repeating with other bytes.

## Rules

- Canceled, stale, unapproved and partial changes cannot become published versions: only an accepted revision is exported, and readers accept only revisions that chain and verify.
- A stale exporter can only repeat identical bytes. Two valid revisions on one predecessor stop automatic advancement as a fork.
- A late response from an abandoned attempt never replaces a winner, because every receipt and acceptance is bound to its attempt and operation identifiers.
- The service checks what it can without plaintext: ciphertext lengths and digests against receipts, the reservation, the predecessor, grants and signatures with public keys. It never sees names, plaintext digests or keys.
- The user never resends file data to repair an index or an export.
