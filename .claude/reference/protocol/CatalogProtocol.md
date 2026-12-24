# Catalog Protocol

## Description

The operations through which clients read history and publish changes, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions) and the lifecycle of [Publication](../publication/Publication.md#publication).

## Operations

```
createVault:
  needs: Operation identifier, the signed bootstrap record and the signed first revision, from [VaultCreation](../keys/VaultCreation.md#vault-creation). The first revision carries this operation and no reservation.
  returns: The vault with revision 1 accepted, or the existing result for a repeat. The bootstrap goes to every recovery root through the export of revision 1.
  errors: vaultExists, accountDenied, signatureInvalid, bindingMismatch, grantDenied.
getHead:
  returns: The latest visible revision number and digest, and any accepted revision still being exported.
getRevisions:
  needs: A starting revision and a cursor.
  returns: Signed revision records in order, with their exported state.
getRecords:
  needs: The bootstrap, or the digests of manifests or of key envelope records, which a recovery key rotation needs. A client reads snapshots from a storage root.
  returns: The exact signed bytes. The service answers from a copy in its database that matches the digest, so that a list of a thousand files costs no request per file at the storage target. A copy that is not there yet is read from the target once and kept when it matches the digest and is at most the size that [ServiceSchema.manifestCopyBytes](../service/ServiceSchema.md#manifest-copy-bytes) names. An identifier that the service knows no stored record of is left out of the answer.
reserve:
  needs: Operation identifier, predecessor revision and digest, referenced version identifiers.
  returns: A reservation identifier and its lifetime. A repeat answers the same reservation with the time that it has left.
  errors: staleHead with the current head, reservationBusy with retry-after, missingReceipts listing versions not fully stored, reservationExpired for a repeat whose reservation ended unused, grantDenied.
commit:
  needs: Reservation identifier, operation identifier and the signed revision bytes.
  returns: The state that the revision reached, with its number, or for a repeat the state that it has reached by then. The service waits up to a second for visible before it answers, so that a client seldom asks again.
  errors: reservationExpired, operationConflict, signatureInvalid, grantDenied, bindingMismatch.
commitStatus:
  needs: Operation identifier.
  returns: unknown, accepted, exported or visible, with the revision number.
putRecord:
  needs: A snapshot, a head checkpoint or a key envelope record signed by the owner device of the request, for a visible revision.
  returns: The record stored with its exact bytes in every recovery root, read back, and later copied to every other target.
  errors: signatureInvalid, bindingMismatch, grantDenied.
submitPlan:
  needs: A deletion plan signed by an owner device: its revision number and digest, its reason, and each exact locator with the target, key, ciphertext length and digest.
  returns: The plan stored under its identifier, with its dry run: what it would delete, what it keeps and why, whether it is stale or waits, and when its grace ends. A second submit of the same plan identifier answers with the plan already stored.
  errors: signatureInvalid, bindingMismatch, grantDenied.
listPlans:
  returns: Every plan of the vault in the order in which the service stored it, with its identifier, its state of [GarbageCollection.states](../storage/GarbageCollection.md#states), its dry run or its result, and the reason that halts deletion of the vault, if any, such as a stale plan or a revision whose manifest or objects the service cannot resolve.
cancelPlan:
  needs: A pending or stale plan.
  returns: The canceled plan. Canceling a stale plan ends its halt. A plan that is executing, done or already canceled answers as it is.
getCoverage:
  returns: The latest visible revision. For each storage target, its role, its kind and location hint, the highest revision whose records and objects it holds, the lag behind the visible head, the objects and bytes still to copy, whether that coverage is provisional, the revision that a client last confirmed through an independent path, with its digest, its time, the device that confirmed it and the count of objects it sampled, the last error of a target that fails and since when it fails, and the counts of its last complete check.
confirmCoverage:
  needs: The target, the revision number and digest that an authorized client found in that root through its own read path, and the count of objects it sampled.
  returns: The recorded confirmation. The service records only what the client states and never treats a replica as confirmed on its own evidence.
  errors: bindingMismatch, grantDenied.
```

## Rules

- Duplicate, late and reordered commits resolve by operation and reservation identifiers: one is accepted, the others return that result or a conflict.
- The service accepts a first revision only when it verifies against the bootstrap that travels with it, and the signed-in account that created the vault owns it.
- A reservation belongs to the operation and the device that made it. A commit names that reservation and that operation, is signed by that device, has the number after the reservation's predecessor and that predecessor's digest, and names only manifests that the service already holds. Anything else is a binding mismatch.
- getHead, getRevisions, getRecords, commitStatus, listPlans, getCoverage and confirmCoverage need a current grant of the device with the read capability; reserve and commit need contribute; createVault, putRecord, submitPlan and cancelPlan need manage. A device whose grant does not hold the capability that the operation needs is refused with grantDenied. A device whose grant was revoked may still call getRevisions for the revisions up to and including the one that revokes it, and nothing else.
- A revision the service cannot export within a minute keeps the accepted state, and the client shows Saving recovery record.
- Coverage that only the service recorded is provisional. A client shows a replica as an independent copy only after its own check of that root.
