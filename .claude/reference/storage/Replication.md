# Replication

## Description

How ciphertext and recovery records are copied and moved between targets and failure domains without ever leaving a version with fewer verified copies than before.

## Copy

- Copy ciphertext objects first and verify each exact copy, then the recovery records, then a complete checkpoint of coverage.
- The replica is discoverable from its own root without the primary, through its [ReplicaInventory](../archive/ReplicaInventory.md#replica-inventory).
- Restoration is tested with the whole primary location missing.

## Move

- Copy, verify, publish a signed location record through an authorized client, confirm external coverage, and only then retire old locations under retention.
- A replica that only the service recorded is provisional until a client confirms it.
- On partial failure the original location stays.

## Backup

- A backup is another failure domain with separate credentials and, preferably, separate administration.
- Provider versioning helps against overwrites but is never counted as a backup.
- Live data has no blanket expiration rule at any provider.
