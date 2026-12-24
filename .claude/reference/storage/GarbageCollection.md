# Garbage Collection

## Description

How objects are deleted when the service cannot read what references

### Them

only through a client-signed plan, revalidated against the

current head, executed by a restricted identity after a grace period, and stopped whenever anything is uncertain.

## Plan

- An owner device with manage, as [Grants](../keys/Grants.md#grants) defines, computes the objects that no retained revision, snapshot, pin or share needs at a committed revision, and signs a deletion plan that names that revision and each exact replica locator.
- A worker with only derive or verify can never sign a plan.
- A plan binds the vault that it names and the device that signs it. A plan of another vault or of another device is a binding mismatch, and a plan whose signature no current manage key of its device verifies is refused.
- A plan names one to 100000 locators.
- A locator is deleted only when it names a configured target and the key of an object of this vault, and a receipt records that object with the length and the digest of the locator. Any other locator is kept, with the reason that the report gives, and deletes nothing.
- Every plan runs first as a dry run that reports what it would delete. A plan whose dry run finds it stale is stored as stale, and it halts every plan of its vault at once.
- In v1 a plan names the objects that only purged versions use. An object that a version which is not purged also uses is not named. Trash expiry first purges what has been in trash longer than the trash days, in a signed revision, so that a plan never names an object of a node that can still be restored.
- A device that builds a plan can first expire the trash of its vault. The request for the plan says whether it does.
- The previews, streaming copies and jobs of a purged version go with the purge, as [ProcessingJobs](../media/ProcessingJobs.md#processing-jobs) describes, and wait for no plan and no grace, because the purge is already signed and final. Before it signs a plan, the device has the service delete any that are still there for a purged version of the vault.

## Max Plan Locators

100000

## States

```
pending: Signed and waiting for its grace or for what it waits for.
executing: Taken by a worker under a lease.
done: Executed to its end, with the result in its report.
stale: Revalidation found its revision gone or its objects referenced again. It deletes nothing and halts every plan of its vault.
canceled: The owner canceled it.
```

## Execution

- A separate restricted storage identity executes plans after the deletion grace of [RetentionDefaults](./RetentionDefaults.md#retention-defaults), with fenced leases and an audit trail.
- Immediately before each deletion it revalidates: the head, every revision after the plan's revision, active sessions and reader leases, pending replica jobs, retained snapshots and shares. Each revision header lists the manifests it references, and each manifest lists its objects, so this needs no plaintext.
- A plan whose revision is not a visible revision with the plan's digest is stale at once.
- An object that any revision after the plan's revision references, for example through a restore from trash, or that is pinned or being copied by a pending replica job, is not deleted, and the plan is marked stale. The last verified copy of a referenced object is never deleted.
- A stale plan, an ambiguous reference or an unhealthy catalog halts all deletion and shows the reason in the owner console.
- A plan whose revision a target does not cover yet, or that waits for a revision still being published, waits; it is not stale.
- A worker takes a plan under a lease whose epoch it raises. An executor whose epoch was raised deletes nothing more, and a plan whose lease ended is taken again. The report of a later revalidation replaces the report of the dry run, and the count of deletions includes a locator whose object was already gone.
- A deletion that fails leaves the plan unfinished, so that it is taken again.
- An executed plan also deletes its objects at a target that was configured after the signature, since the plan proves that nothing needs them. The check of a target deletes what a finished plan covers when the target still has it.

## Staging

- Failed staging attempts are removed from an isolated staging namespace only after the abandoned staging period and a fresh check that no accepted revision names them.
- The period counts from the last activity of the session of the attempt. An object whose attempt lost to another is removed when no receipt records it, and an object of a winning attempt stays when a receipt records it or when any revision of the vault names a manifest of its session.
- The cleanup removes the object at every target and records the removal, so that the check of a target never copies it back.
