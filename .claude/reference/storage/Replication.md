# Replication

## Description

How ciphertext and recovery records are copied and moved between targets and failure domains without ever leaving a version with fewer verified copies than before.

## Copy

- Copy ciphertext objects first and verify each exact copy, then the recovery records, then a complete checkpoint of coverage.
- The replica is discoverable from its own root without the primary, through its [ReplicaInventory](../archive/ReplicaInventory.md#replica-inventory).
- Restoration is tested with the whole primary location missing.
- The first target is the primary: the relay stores objects and manifests there, and every recovery root receives each revision before it is visible. Every other target then receives, in revision order and after visibility, the objects and manifests that each revision references, the bootstrap with revision 1, then the revision record, each verified by a read back. Its coverage is the highest revision copied this way.
- Where [Placement](./Placement.md#placement) spreads the objects, each target receives the records of every revision and only the objects that belong there. Its coverage then ends before the first revision that needs an object it does not have.
- A copy that stops part-way is taken up again from the first item that is not yet verified. Only one copy of a vault to a target runs at a time, and a copy whose service stopped is free again at the next start.
- An object that no target has keeps the coverage below its revision, since coverage promises a complete history. The objects and manifests of later revisions are copied all the same, and the missing ones are counted and told.
- A copy of a snapshot or a derivative that fails is tried again with a growing pause, and its reason is part of the coverage.
- A target marked as a replica is not a recovery root of publication: publication never waits for it, and it receives a revision only after the revision's objects.
- A snapshot or a head checkpoint is copied to another target once that target covers the revision that the record names.
- Derivatives are copied to every target too, outside the revision order. A purge deletes them at every target.

## Check

- Every target is checked as a whole when it is new and then every seven days. Each object and record that the service knows is read there and compared with its digest.
- On another target than the first it compares and repairs the revision records, snapshots and head checkpoints only up to the revision that the target covers, because a revision record on a target promises its objects. The replication alone puts later ones there.
- An object that belongs to other targets is not missing here.
- A snapshot or a head checkpoint that the service accepted in the last ten minutes is left out: its write may still be on its way.
- What is missing or damaged is written again from a target that has the right bytes and is read back. What a purge deleted is never written again.
- A damaged object is replaced in one step, after the right bytes were found, so that a stop in between loses nothing.
- An object that cannot be read, as on a failing disk, counts as damaged when the medium refused it. Any other failure of one object is counted and reported, and the check goes on with the next. It ends early only when the target itself does not answer.
- A signed record that no target has whole comes back from the database, which keeps its exact bytes.
- The problem of one target never keeps another from its check.
- When no target has the right bytes, the check reports the loss and changes nothing.
- After a restore of the database the log of deletions can be older than storage. What is then missing everywhere is reported as unexplained, not as lost, until a signed plan names it. The service never notes a deletion that no plan explains.
- A target that had objects and now shows none of them is reported and not filled again by itself, since it can be a disk that is not mounted.

## Primary

- Another target becomes the primary when it is written first in the configuration. Before that, with the service stopped, a check of that target brings it up to date and ends without a loss.
- The service remembers its primary. With another one it starts only when that target covers the head of every vault and its last check found no loss; otherwise it names the check to run. When the former primary is destroyed, the operator can accept the new one by name. The first start after a restore of the database accepts it by itself and asks for the check, since a lost server has no former primary.
- The former primary can stay as a replica or leave the configuration. The service never deletes its files when it leaves.

## Move

- Copy, verify, publish a signed location record through an authorized client, confirm external coverage, and only then retire old locations under retention.
- A replica that only the service recorded is provisional until a client confirms it. The coverage of a target is provisional until a client confirms that revision or a later one there.
- On partial failure the original location stays.

## Backup

- A backup is another failure domain with separate credentials and, preferably, separate administration.
- Provider versioning helps against overwrites but is never counted as a backup.
- Live data has no blanket expiration rule at any provider.
