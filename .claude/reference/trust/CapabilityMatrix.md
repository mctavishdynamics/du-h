# Capability Matrix

## Description

What each actor of [Actors](./Actors.md#actors) may read, change, grant, recover, maintain and delete. It holds for an operator that is honest, curious, compromised or gone, because no row depends on the operator's restraint.

## Rules

- Each capability that touches plaintext or a signature is enforced by keys that the actor holds or lacks, never by a check that the service alone performs.
- The service checks vault, scope, action, device, version and object on every operation as a second line, so an honest service also refuses what a client would reject.
- Anything that a row does not grant is denied.

## Owner Device

```
read: Every node, version, derivative and history entry of the vault.
change: Upload, rename, move, version restore, trash and purge.
grant: Enrol and revoke devices, sign grants and successor signing keys, approve workers.
recover: Export, verify and rotate the recovery key file. Restore with the reader like anyone with a kit.
maintain: Sign snapshots, compaction, location records and deletion plans.
delete: Sign a deletion plan against a committed revision.
```

## Enrolled Device

```
read: The nodes and versions of its granted scope.
change: What its capabilities allow inside its scope. A device without manage cannot widen a scope.
grant: Nothing.
recover: Nothing beyond its scope. It never holds the recovery identity.
maintain: Verification and derivative work inside its scope when its grant says so.
delete: Move to trash inside its scope when its grant includes contribute.
```

## Headless Worker

```
read: The versions of its granted scope that its job types need.
change: Publish encrypted derivatives, index fragments and maintenance reports into its granted namespace. Never a source version, a name or a catalog entry.
grant: Nothing.
recover: Nothing.
maintain: The jobs of its grant, within its resource budgets.
delete: Nothing. It cannot sign a deletion plan.
```

## Contributor

```
read: In the team-sharing phase, the shared folder.
change: In the team-sharing phase, add and update files in the shared folder.
grant: Nothing.
recover: Nothing. The owner's recovery path covers each contribution.
maintain: Nothing.
delete: In the team-sharing phase, trash only, inside the shared folder.
```

## Viewer

```
read: In the team-sharing phase, the shared folder.
change: Nothing. A viewer cannot replace a file or produce an authoritative catalog commit.
grant: Nothing.
recover: Nothing.
maintain: Nothing.
delete: Nothing.
```

## Operator

```
read: Ciphertext, opaque identifiers and the fields of the observable metadata list. No name, path, plaintext digest, key, preview or search text.
change: Quotas, accounts, storage targets and placement policy. It can suppress, delay or roll back, which clients detect as far as the history rules allow.
grant: Accounts and service sessions only. A session never unlocks a vault and an operator approval never enrols a device.
recover: Operational restore of the database. Never content decryption.
maintain: Ciphertext copying, checksum comparison, capacity and transfer coordination.
delete: Execute a client-signed deletion plan after its grace period. Abandoned staging after expiry.
```

## Storage Custodian

```
read: Encrypted objects, opaque object keys, object sizes and times.
change: It can omit, replace, reorder or replay objects. Authentication detects each change except the omission of a whole recent tail.
grant: Storage credentials of its own targets.
recover: Nothing without a recovery key file.
maintain: Provider-level copies and versions.
delete: It can delete objects. No encryption prevents that. Replicas in other failure domains mitigate it.
```

## Recovery Holder

```
read: Every recoverable version and name, given read access to the archive.
change: Nothing in the archive. The reader is read-only.
grant: Nothing. It cannot sign as the owner.
recover: Restore into a directory or seed a fresh vault under a new owner authority.
maintain: Nothing.
delete: Nothing.
```
