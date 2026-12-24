# Catalog Protocol

## Description

The operations through which clients read history and publish changes, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions) and the lifecycle of [Publication](../publication/Publication.md#publication).

## Operations

```
createVault:
  needs: Operation identifier, the signed bootstrap record and the signed first revision, from [VaultCreation](../keys/VaultCreation.md#vault-creation).
  returns: The vault with revision 1 accepted, or the existing result for a repeat. The bootstrap goes to every recovery root through the export of revision 1.
  errors: vaultExists, signatureInvalid, bindingMismatch.
getStorage:
  does: Tells the account where the storage targets are, before a vault exists, because the first revision and the kit name them.
  returns: For each target its kind and one line of text: a folder on the server, or the bucket and prefix with endpoint and region. Never a credential.
  errors: accountDenied, for an account that may not create vaults.
getHead:
  returns: The latest visible revision number and digest, and any accepted revision still being exported.
getRevisions:
  needs: A starting revision and a cursor.
  returns: Signed revision records in order, with their exported state. The branches of a fork that the owner has to resolve come with the state forked. A page with a continuation also holds the revisions that it gave up.
getRecords:
  needs: The bootstrap, or identifiers of manifests, snapshots, inventories or envelopes.
  returns: The exact signed bytes. The service answers from a copy in its database that matches the digest, so that a list of a thousand files costs no request per file at the storage target. A copy that is not there yet is read from the target once and kept.
reserve:
  needs: Operation identifier, predecessor revision and digest, referenced version identifiers. An owner device that goes on from an earlier revision also names the present head, which it gives up.
  returns: A reservation identifier and its lifetime.
  errors: staleHead with the current head, reservationBusy with retry-after, missingReceipts listing versions not fully stored, grantDenied, historyForked while the owner has to resolve a fork, historyIncomplete while storage lacks a part of the history that the database does not have.
commit:
  needs: Reservation identifier, operation identifier and the signed revision bytes.
  returns: The state that the revision reached, with its number, or the existing result for a repeat. The service waits up to a second for visible before it answers, so that a client seldom asks again.
  errors: reservationExpired, signatureInvalid, grantDenied, bindingMismatch, missingReceipts listing manifests whose objects are not stored any more.
commitStatus:
  needs: Operation identifier.
  returns: unknown, accepted, exported or visible, with the revision number.
putRecord:
  needs: A snapshot or head checkpoint signed by the owner device of the request, for a visible revision; or a supplementary key envelope of that device for a pinned recovery key and a record of the vault.
  returns: The record stored with its exact bytes in every recovery root, read back, and later copied to every other target.
  errors: signatureInvalid, bindingMismatch, grantDenied.
getKeyEnvelopes:
  returns: The supplementary recovery key envelopes of the vault, in pages.
submitPlan:
  needs: A deletion plan signed by an owner device: its revision number and digest, its reason, and each exact locator with the target, key, ciphertext length and digest.
  returns: The plan with its dry run: what it would delete, what it keeps and why, whether it is stale or waits, and when its grace ends.
  errors: signatureInvalid, bindingMismatch, grantDenied.
listPlans:
  returns: Every plan with its state, dry run or result, and the reason that halts deletion of the vault, if any.
cancelPlan:
  needs: A pending or stale plan.
  returns: The canceled plan. Canceling a stale plan ends its halt.
getCoverage:
  returns: For each storage target, its role, its kind and location hint, the highest revision whose records and objects it holds, the lag behind the visible head, the objects still to copy, and the revision that a client last confirmed through an independent path, with its time. Also what keeps a copy behind, the free space and the last check of each target, whether the database is backed up and when that was last tested, and the space of the vault as getUsage of the transfer protocol gives it.
confirmCoverage:
  needs: The target, the revision number and digest that an authorized client found in that root through its own read path, and the objects it sampled.
  returns: The recorded confirmation. The service records only what the client states and never treats a replica as confirmed on its own evidence.
  errors: bindingMismatch, grantDenied.
```

## Rules

- Duplicate, late and reordered commits resolve by operation and reservation identifiers: one is accepted, the others return that result or a conflict.
- The service accepts a first revision only when it verifies against the bootstrap that travels with it, and the signed-in account that created the vault owns it.
- A revision the service cannot export within a minute keeps the accepted state, and the client shows Saving recovery record. It makes no second change until then and never repeats the first one; a change that had to wait is made afterwards.
- Coverage that only the service recorded is provisional. A client shows a replica as an independent copy only after its own check of that root.
