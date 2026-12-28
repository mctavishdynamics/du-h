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

## Converter

```
read: One version that a person lent it the version key of, until the conversion ends.
change: Nothing.
grant: Nothing.
recover: Nothing.
maintain: Nothing.
delete: Nothing.
```

## Fetcher

```
read: What a website sends for a link that a person gave, while it passes through. Of what is stored, one ZIP file that a person lent it the version key of, until it is unzipped.
change: Write encrypted segments into the upload sessions of one download. It signs nothing, so that nothing of it is in the vault before a device with contribute signed it.
grant: Nothing.
recover: Nothing.
maintain: Nothing.
delete: Nothing.
```

## Contributor

```
read: In the team-sharing phase, the shared folder.
change: In the team-sharing phase, add, update, rename and move files in the shared folder, and restore an earlier version or a file from its trash.
grant: Nothing.
recover: Nothing. The owner's recovery path covers each contribution.
maintain: Nothing. Placement, version limits and deletion plans stay with an owner device.
delete: In the team-sharing phase, trash only, inside the shared folder. A purge needs manage, and every reader refuses one by a contributor.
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

## Manager

```
read: In the team-sharing phase, the shared folder.
change: In the team-sharing phase, what an owner device may change there.
grant: Invite, approve and remove people in the shared folder. Never remove a device of the owner.
recover: Nothing. The recovery recipient stays that of the owner, and clients and service refuse another one from a manager.
maintain: What an owner device maintains in the shared folder.
delete: What an owner device deletes in the shared folder.
```

## Operator

```
read: Ciphertext, opaque identifiers and the fields of the observable metadata list. No name, path, plaintext digest, key, preview or search text.
change: Quotas, accounts and storage targets. It can suppress, delay or roll back, which clients detect as far as the history rules allow.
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
