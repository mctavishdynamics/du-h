# Garbage Collection

## Description

How objects are deleted although the service cannot read what references them. This happens only through a client-signed plan, revalidated against the current head, executed after a grace period, and stopped whenever anything is uncertain. The only other ways are the cleanup of failed uploads and the end of a whole vault with its account.

## Plan

- An owner device with manage, as [Grants](../keys/Grants.md#grants) defines, computes the objects that no retained revision, snapshot, pin or share needs at a committed revision, and signs a deletion plan that names that revision and each exact replica locator.
- An owner device plans a cleanup when the owner asks for it, after it showed how much that would free, and by itself at most once a day while it is open. The browser and the desktop use the same plan. Objects that a waiting or finished plan names are not planned again.
- A worker with only derive or verify can never sign a plan.
- A plan binds the vault that it names and the device that signs it. A plan of another vault or of another device is a binding mismatch, and a plan whose signature no current manage key of its device verifies is refused.
- A plan names one to 100000 locators.
- A locator is deleted only when it names a configured target and the key of an object of this vault, and a receipt records that object with the length and the digest of the locator. Any other locator is kept, with the reason that the report gives, and deletes nothing.
- Every plan runs first as a dry run that reports what it would delete. A plan whose dry run finds it stale is stored as stale, and it halts every plan of its vault at once.
- In v1 a plan names the objects that only purged versions use. An object that a version which is not purged also uses is not named. Trash expiry first purges what has been in trash longer than the trash days, in a signed revision, so that a plan never names an object of a node that can still be restored.
- The desktop daemon of an owner device does this once a day by itself, when it is unlocked, online and has no transfer. It does nothing while another plan is open or deletion is halted, and signs no plan when nothing is expired or unused. The owner sees when it last ran and can cancel the plan during the grace.
- The age of an item in trash counts from the latest time in the history up to the revision that moved it there; a time in the future does not count. A daily run of the desktop also counts from its last run before the item was there, and purges only what an earlier run saw in the trash. A false date from another device so never ends the trash days early there.
- A person who asks for a cleanup can first see what would be purged, with place, size and date, and nothing changes.
- The same run purges the versions beyond the confirmed [VersionLimit](./VersionLimit.md#version-limit) of the vault, in the same signed revision as the expired trash.
- More objects than the service accepts in a plan take more plans. What an earlier plan deleted is kept in a dry run as already deleted and counts no space.
- The previews, streaming copies and jobs of a purged version go with the purge, as [ProcessingJobs](../media/ProcessingJobs.md#processing-jobs) describes, and wait for no plan and no grace, because the purge is already signed and final. A cleanup has the service delete any that are still there for a purged version of the vault before it signs a plan.

## Max Plan Locators

100000

## States

```
pending: Signed and waiting for its grace or for what it waits for.
executing: Taken by a worker under a lease.
done: Executed to its end, with the result in its report.
stale: Revalidation found its revision gone, its objects referenced again, or a reference that it cannot resolve. It deletes nothing and halts every plan of its vault.
canceled: The owner canceled it.
```

## Execution

- The service executes plans after the deletion grace of [RetentionDefaults](./RetentionDefaults.md#retention-defaults), with fenced leases and an audit trail.
- A target can have separate deletion credentials, as [ServiceConfiguration](../operations/ServiceConfiguration.md#service-configuration) states. The service then uses them for deletions only, and uses the other credentials for everything else. Where the provider offers restricted identities, the operator configures them, and the ordinary credentials cannot delete.
- Without them, the credentials that write can also delete, and the service says so in its log. Then only the checks of the service, and no limit at the provider, keep an object that no plan, no cleanup and no check of a target names.
- A plan runs in batches. Before each batch, under the lock that the commits of the vault take, the service revalidates the plan against the current head: the lease epoch, every revision after the plan's revision, the retained snapshots, the receipts of open upload sessions, and the revisions that a target does not cover yet. No commit runs between that look and the deletions of the batch. Each revision header lists the manifests it references, and each manifest lists its objects, so this needs no plaintext.
- Reader leases, pins and shares join this check with the features that need them. V1 has none, so a long download can lose an object that a plan deletes in the meantime.
- A plan whose revision is not a visible revision with the plan's digest is stale at once.
- An object that any revision after the plan's revision references, for example through a restore from trash, or that a target still has to receive, is not deleted, and the plan is marked stale. The last verified copy of an object that the service finds referenced is never deleted.
- A stale plan halts all deletion of its vault. So does any later revision or any snapshot whose manifest or objects the service cannot resolve, because it could need any object. The reason names the revision and the manifest. The page Storage and copies shows an owner device the reason and lets it cancel the plan.
- Purges are encrypted, so the service cannot tell which versions of the plan's own revision and of earlier ones still count. For those it relies on the plan that the owner device signed. A plan that an owner device computed wrongly is not caught there.
- Revisions on an abandoned branch count as later ones, except where the service never had one of their manifests: no storage gave it, so nothing can be restored from it.
- A plan whose revision a target does not cover yet, or that waits for a revision still being published, waits; it is not stale.
- Before the first deletion of a plan the service marks its objects. A commit that names a marked object is refused, and the client uploads it again.
- A worker takes a plan under a lease whose epoch it raises. An executor whose epoch was raised deletes nothing more, and a plan whose lease ended is taken again. The count of deletions includes a locator whose object was already gone.
- A deletion that fails leaves the plan unfinished, so that it is taken again.
- An executed plan also deletes its objects at a target that was configured after the signature, since the plan proves that nothing needs them. The check of a target deletes what a finished plan covers when the target still has it.

## Staging

- Failed staging attempts are removed only after the abandoned staging period and a fresh check that no accepted revision names them. An upload whose version is visible is never looked at again.
- A staged segment is an object of its vault, under a random key like any other. The period counts from the last activity of its upload.
- Where an accepted revision or a snapshot names a manifest that the service does not know, it removes no staging of that vault: the manifest can belong to the upload that looks abandoned.
- The check, the end of the manifest and the note of what is to be deleted are one transaction while no commit of the vault runs. The objects are deleted after it. A stop in between leaves garbage that the next run deletes, never a version without its data.
- The cleanup removes the object at every target and records the removal, so that the check of a target never copies it back.

## Closure

- The vaults of an account go when the waiting time of its closure in [AccountLifecycle](../trust/AccountLifecycle.md#account-lifecycle) is over. No owner device signs a plan for that, because nothing of the vault stays that a plan could protect.
- One transaction, under the lock that the commits of each vault take, looks once more at the owner and the time, writes down the key of every stored object and record of these vaults, and takes the vaults out of the database. No other part of the service then copies, checks or repairs them.
- The cleanup of staging deletes what was written down, with the deletion credentials, at every target of the operator, and tries again what a target did not delete. It looks a second time an hour later, for a copy that was on its way.
- Each deletion enters the log like that of a plan.
- No storage of a customer is among the targets, as [CustomerStorage](./CustomerStorage.md#customer-storage) states.
- A deletion plan of an account that is suspended or waits for its closure does not run. It goes on when the account is open again.
