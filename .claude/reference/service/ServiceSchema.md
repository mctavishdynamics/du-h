# Service Schema

## Description

What the database of the service indexes about the vaults that it coordinates, and the constraints that hold when a request repeats or two services touch it at the same time.

## Rules

- The service creates the schema in one transaction when it opens the database, and an advisory lock lets one service apply it at a time. The first schema is safe to repeat. Each later change is a numbered step that runs once, on a new database and on an old one, and the database keeps the number of the last step.
- [DatabaseOperations.migrations](../operations/DatabaseOperations.md#migrations) states how the schema changes, and which schema stops the start. The message then names both versions, and the service opens no storage target.
- A rule that a repeated request or a second service must not break is a constraint of the database, and not only a check of the code.
- The database holds identifiers, digests, ciphertext, the signed records and the times of operations. It holds no name, no plaintext digest and no key, as [ObservableMetadata](../trust/ObservableMetadata.md#observable-metadata) lists.

## Manifest Copy Bytes

1048576

## Contents

```
vaults: The vault, the account that owns it, the operation that created it, the bootstrap record with its digest, and the reason that halts its deletions, if any. The creating operation is unique, so a repeated request finds the vault that exists. The bytes that a vault uses are counted beside it.
revisions: Each accepted revision with its number, digest, exact signed bytes, operation, reservation, storage key, signer device and the times it was accepted, exported and became visible, in the states of [Publication](../publication/Publication.md#publication). A vault has one revision for each number, operation and digest. The export job of a revision keeps its lease epoch, the end of its lease, its attempts and its last error.
forks: The revisions of the branches between which the owner has to choose, those that a continuation gave up with the number of that continuation, and the reason why a vault takes no change.
reservations: The reservation of a vault with its operation, device, predecessor revision and digest, referenced version identifiers, state and expiry. The database allows one active reservation for each vault and keeps the reservation of an operation once, so a second writer waits and a repeat of an operation answers the reservation that exists.
uploads: One session for each operation of a vault, with its device, geometry, target, state and last activity. For each segment index it keeps the attempts with their objects, lengths, digests and their state of writing, won or retired, and one receipt of [UploadSession](../transfer/UploadSession.md#upload-session) for each confirmed index. An object belongs to one attempt.
manifests: One row for each stored manifest with its digest, version, session, storage key, stored bytes, the objects of its segments and whether its version is visible. A read from a storage target keeps a copy of the signed bytes, of at most 1048576 bytes, when the bytes match the digest.
ownerRecords: The signed records of owner devices that are neither revisions nor manifests, such as snapshots, head checkpoints and key envelope records, with their kind, number, storage key, exact bytes, signer and time of store.
pairings: Each pairing request with its vault, device, public signing key and unwrap recipient, platform, the capabilities that it asks for, its state of pending, approved or rejected, the end of its lifetime, its decision, the grant that approved it, the access epoch and the envelope for the new device.
keyEnvelopes: The opaque envelopes of the scope access keys, with the grant, the access epoch and the time of store. A grant can have several for one epoch, of which the newest stay.
deviceNonces: The nonce of each signed request of a device, with the time until which the service refuses a second use of it, as [ProtocolMessages](../protocol/ProtocolMessages.md#protocol-messages) states.
devicesSeen: For each device and vault, the time the service saw it last.
webSessions: Each web session by the digest of the secret in its cookie, with the account, the provider subject and the times of its creation and its last use, so that a copy of the database opens no session, as [AccessControl](../trust/AccessControl.md#access-control) states.
signIns: Each sign-in of the browser client that waits for the provider: the digest of its state, the verifier of its proof key, its nonce and its expiry.
replicaProgress: For each vault and target, the highest revision that the target holds, the lease of its copy, its attempts and last error, and the last confirmation of a client with the revision, its digest, its time, the device and the count of objects that it sampled.
replicas: Each verified copy that the service wrote or found, by target and key, with its vault, length, digest and time of verification.
targetChecks: The last complete check of each target, as [Replication](../storage/Replication.md#replication) describes, with its time, the counts of checked, copied, repaired and lost objects, and the time the owner was told of it. The objects that no target has, and those that a restored database cannot explain, are kept by key.
targetHealth: For each target, the time it answered last, since when it fails and its last error.
alerts: Each problem that is open now, with its text, the time it began and the time the owner was told last, as [Observability](../operations/Observability.md#observability) describes.
jobs: Each processing job of [JobProtocol](../protocol/JobProtocol.md#job-protocol) with its vault, the job key that is unique in the vault, the creating device, the encrypted details and their signature, its state, lease epoch, lease holder, lease end, attempts, the encrypted reason of its last failure and the times it was created and finished.
sidecars: Each published sidecar with its digest, source version, job, storage key, signer device, the public key of that signer, its output role and the time of publication, by source version.
deletionPlans: Each signed plan of [GarbageCollection](../storage/GarbageCollection.md#garbage-collection) with its vault, revision number, signer, short reason, exact bytes and signature, state, the end of its grace, the time before which a waiting plan is not taken again, the report of its dry run or result, the count of objects that it deleted, the lease of its execution and the times it was created and finished.
deletionLog: Each attempt of a plan at one object, with the plan, the vault, the target, the key, the result and the time, indexed by key, so that a check never writes a purged object again.
stagingRemoved: Each staging object that the cleanup removed, with its vault, key and time.
serviceState: Facts about this database by name, such as the timeline of its last start, which the service compares after a restore, its primary target, the marks of the targets and the steps of the schema.
accounts: Each account that owns or owned a vault or was invited, by its issuer and subject, with an opaque identifier, its quota, since when it is suspended, and since when, by whom and until when a closure waits, as [AccountLifecycle](../trust/AccountLifecycle.md#account-lifecycle) describes. The invitations keep the digest of their secret, their quota, their lifetime and the account that used them.
administrators: The accounts to which a command on the server gave the role, and the audit record of what administrators and accounts changed.
customerTargets: The storage of an account of [CustomerStorage](../storage/CustomerStorage.md#customer-storage): its place, its use, its sealed credentials, whether it holds everything, since when it fails and why. Its copies and its progress stand beside those of the other targets.
closureKeys: The keys of the objects of closed accounts that are still to be deleted, with the time of the first deletion.
backupState: What the backup containers say of themselves, for the alerts.
backupTests: The restore tests of the database backup: the mark that was written after the base backup, when the test started and finished, and the reason it failed, as the restore test of [DatabaseOperations](../operations/DatabaseOperations.md#database-operations) describes.
```
