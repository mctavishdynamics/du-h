# Replication

## Description

How ciphertext and recovery records are copied and moved between targets and failure domains without ever leaving a version with fewer verified copies than before.

## Copy

- Copy ciphertext objects first and verify each exact copy, then the recovery records, then a complete checkpoint of coverage.
- The replica is discoverable from its own root without the primary, through its [ReplicaInventory](../archive/ReplicaInventory.md#replica-inventory).
- Restoration is tested with the whole primary location missing.
- The first target is the primary: the relay stores objects and manifests there, and every recovery root receives each revision before it is visible. Every other target then receives, in revision order and after visibility, the objects and manifests that each revision references, then its record, each verified by a read back. Its coverage is the highest revision copied this way.
- A target marked as a replica is not a recovery root of publication: publication never waits for it, and it receives a revision only after the revision's objects.

## Move

- Copy, verify, publish a signed location record through an authorized client, confirm external coverage, and only then retire old locations under retention.
- A replica that only the service recorded is provisional until a client confirms it.
- On partial failure the original location stays.

## Backup

- A backup is another failure domain with separate credentials and, preferably, separate administration.
- Provider versioning helps against overwrites but is never counted as a backup.
- Live data has no blanket expiration rule at any provider.
