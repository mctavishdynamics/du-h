# Replication

## Description

How ciphertext and recovery records are copied and moved between targets and failure domains without ever leaving a version with fewer verified copies than before.

## Copy

- Copy ciphertext objects first and verify each exact copy, then the recovery records, then a complete checkpoint of coverage.
- The replica is discoverable from its own root without the primary. The root holds the bootstrap, the manifests, the objects, the revision records, the snapshots, the head checkpoints and the derivatives of the history that it covers, in the same layout as any other root. V1 writes no inventory record.
- Restoration is tested with the whole primary location missing.
- A target is the primary, a recovery root of publication or a replica. The first target is the primary: the relay stores objects and manifests there, and every recovery root receives each revision before it is visible. Every other target then receives, in revision order and after visibility, the objects and manifests that each revision references, the bootstrap with revision 1, then the revision record, each verified by a read back. Its coverage is the highest revision copied this way.
- A copy that stops part-way is taken up again from the first item that is not yet verified, and the coverage of a target advances only when every item of a revision is verified. Only one copy of a vault to a target runs at a time, and a copy whose service stopped is free again at the next start.
- A target marked as a replica is not a recovery root of publication: publication never waits for it, and it receives a revision only after the revision's objects.
- A snapshot or a head checkpoint is copied to another target once that target covers the revision that the record names.
- Derivatives are copied to every target too, outside the revision order. A purge deletes them at every target.

## Check

- Every target is checked as a whole when it has no complete check, and then every seven days after one. Each object, manifest, derivative and bootstrap that the service knows is read there and compared with its digest. On the first target the check does the same for every revision record, snapshot and head checkpoint.
- On another target it compares and repairs the revision records, snapshots and head checkpoints only up to the revision that the target covers, because a revision record on a target promises its objects. The replication alone puts later ones there.
- A snapshot or a head checkpoint that the service accepted in the last ten minutes, and the bootstrap of a vault whose first revision is not visible, are left out of the comparison: their write may still be on its way.
- What is missing or damaged is written again from the first target in configuration order that holds the right bytes, the primary first, and is read back. A damaged copy is removed before the good bytes are written, since a published key is never replaced. What a purge deleted is never written again.
- When no target has the right bytes, the check reports the loss and changes nothing. A target that does not answer ends the check with an error, since it may hold the only good copy.
- A target that had objects and now shows none of them is reported and not filled again by itself, since it can be a disk that is not mounted. The sign that a target still holds its objects is the bootstrap of a vault whose history is visible. A target other than the primary that was never checked is filled.

## Primary

- Another target becomes the primary when it is written first in the configuration. Before that, with the service stopped, a check of that target brings it up to date and ends without a loss.
- The former primary can stay as a replica or leave the configuration. The service never deletes its files when it leaves.

## Move

- Copy, verify, add the new storage root in a signed revision of an owner device, confirm external coverage, and only then retire old locations under retention.
- A replica that only the service recorded is provisional until a client confirms it. The coverage of a target is provisional until a client confirms that revision or a later one there.
- On partial failure the original location stays.

## Backup

- A backup is another failure domain with separate credentials and, preferably, separate administration.
- Provider versioning helps against overwrites but is never counted as a backup.
- Live data has no blanket expiration rule at any provider.
