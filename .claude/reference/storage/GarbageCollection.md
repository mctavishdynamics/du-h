# Garbage Collection

## Description

How objects are deleted when the service cannot read what references

### Them

only through a client-signed plan, revalidated against the

current head, executed by a restricted identity after a grace period, and stopped whenever anything is uncertain.

## Plan

- An owner device with manage, as [Grants](../keys/Grants.md#grants) defines, computes the objects that no retained revision, snapshot, pin or share needs at a committed revision, and signs a deletion plan that names that revision and each exact replica locator.
- An owner device plans a cleanup when the owner asks for it, after it showed how much that would free, and by itself at most once a day while it is open. The browser and the desktop use the same plan. Objects that a waiting or finished plan names are not planned again.
- A worker with only derive or verify can never sign a plan.
- Every plan runs first as a dry run that reports what it would delete.
- In v1 a plan names the objects that only purged versions use. Trash expiry first purges what has been in trash longer than the trash days, in a signed revision, so that a plan never names an object of a node that can still be restored.
- The desktop daemon of an owner device does this once a day by itself, when it is unlocked, online and has no transfer. It does nothing while another plan is open or deletion is halted, and signs no plan when nothing is expired or unused. The owner sees when it last ran and can cancel the plan during the grace.
- The age of an item in trash counts from the latest time in the history up to the revision that moved it there; a time in the future does not count. A daily run of the desktop also counts from its last run before the item was there, and purges only what an earlier run saw in the trash. A false date from another device so never ends the trash days early there.
- A person who asks for a cleanup can first see what would be purged, with place, size and date, and nothing changes.
- The same run purges the versions beyond the confirmed [VersionLimit](./VersionLimit.md#version-limit) of the vault, in the same signed revision as the expired trash.
- More objects than the service accepts in a plan take more plans. What an earlier plan deleted is kept in a dry run as already deleted and counts no space.

## Execution

- A separate restricted storage identity executes plans after the deletion grace of [RetentionDefaults](./RetentionDefaults.md#retention-defaults), with fenced leases and an audit trail.
- Immediately before each deletion it revalidates: the head, every revision after the plan's revision, active sessions and reader leases, pending replica jobs, retained snapshots and shares. Each revision header lists the manifests it references, and each manifest lists its objects, so this needs no plaintext.
- An object that any revision after the plan's revision references, for example through a restore from trash, or that is pinned or being copied by a pending replica job, is not deleted, and the plan is marked stale. The last verified copy of a referenced object is never deleted.
- A stale plan, an ambiguous reference or an unhealthy catalog halts all deletion. The page Storage and copies shows an owner device the reason and lets it cancel the plan.
- A plan whose revision a target does not cover yet, or that waits for a revision still being published, waits; it is not stale.
- Before the first deletion of a plan the service marks its objects. A commit that names a marked object is refused, and the client uploads it again.
- An executed plan also deletes its objects at a target that was configured after the signature, since the plan proves that nothing needs them. The check of a target deletes what a finished plan covers when the target still has it.

## Staging

- Failed staging attempts are removed only after the abandoned staging period and a fresh check that no accepted revision names them. An upload whose version is visible is never looked at again.
- The check, the end of the manifest and the note of what is to be deleted are one transaction while no commit of the vault runs. The objects are deleted after it. A stop in between leaves garbage that the next run deletes, never a version without its data.
