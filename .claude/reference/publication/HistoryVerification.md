# History Verification

## Description

How clients and the reader authenticate history from the pinned trust anchor, detect rollback and forks, and limit what they claim about freshness.

## Client State

- Each client keeps, per vault, the pinned trust anchor and its last verified head: the revision number and its digest, with the time it verified it.
- A client keeps this state with its keys, sealed. The desktop keeps it in the file of its keystore. A browser keeps it in browser storage, with a second copy of the head beside it that [LockAndUnlock.browserDevice](../keys/LockAndUnlock.md#browser-device) describes. Browser storage can be lost, so a browser is the weakest observer.

## Rules

- A client accepts a new head only after it verified every [CatalogRevision](../archive/CatalogRevision.md#catalog-revision) from its last head to the new one: the chain of predecessor digests, each signature and each signer's authority at that revision.
- In one session a client asks only for revisions from its last one on, that one included, and for manifests that it does not hold. When the service no longer shows that last revision with the same digest, the client reads everything again before it judges the history. It never verifies the same signed bytes twice in a session.
- A device keeps what it verified for the next unlock: the records, the catalog that they give and the head at their end, sealed with a key that only this device has. The next unlock goes on from there, under the same rules as within a session, so it also asks only for what is new. What it kept never replaces the check against the last verified head: one that was changed, or that ends before that head, is discarded, and the client reads everything.
- A smaller head, or one that does not extend the last verified head, is an error and never a state to fall back to. The client stops writing to the vault and shows a security warning with both revision numbers and the time it verified its own.
- Two valid revisions on one predecessor are a fork. Clients stop automatic advancement and show both branches until an owner resolves it through [HistoryContinuation](./HistoryContinuation.md#history-continuation).
- A new or reset device trusts the history it receives first. It tells the user once, after pairing, that it sees the vault for the first time, trusts the state it received now and notices older states from here on. It shows the revision number beside it, to compare with another device.
- A failed consistency check is shown at once. A head that cannot be fetched is shown as offline; after 24 hours online without a verified refresh, the client shows that the history could not be checked since the last verified time, as a security warning. Online means that the service answered another request since then. A verified refresh ends the warning.
- Authenticated encryption and valid signatures alone never prove that a head is the latest.

## Checks

- Verification starts from the bootstrap record of the recovery kit. The owner key is the trust anchor, the bootstrap recovery epoch is pinned to the bootstrap recovery recipient, and no grant and no witness key exists yet.
- The first revision has the revision identifier that the bootstrap names and the bootstrap digest as its predecessor. Its scope identifier becomes the vault scope.
- Version 1 has one scope for each vault. A grant over another scope gives no capability, and a reader refuses a revision over another scope as an unsupported format.
- A revision extends a verified revision when it names the same vault, the next revision number and the digest of that revision as its predecessor.
- The authority entries of a revision apply in their order, and each one is signed by the owner key that was valid before it. A successor owner key takes effect for the entries that follow it in the same revision. An entry that names another vault is invalid, the recipient of a recovery pin is a valid recipient text, and a recovery epoch is never pinned to two recipients. [Grants](../keys/Grants.md#grants) states what a grant and a revocation need, and [FreshnessWitness](./FreshnessWitness.md#freshness-witness) what a witness key and its policy need.
- A revision names a recovery epoch that a signed record pins.
- The signer of a revision holds, after the authority entries of that revision, a grant over the vault scope whose device identifier and signing key are its own: recorded at or before the revision, not revoked before it, and not expired at its creation time. It holds the manage capability when the revision carries authority entries, catalog key envelopes, a new access epoch, a storage root or a [HistoryContinuation](./HistoryContinuation.md#history-continuation).
- The verified revisions form a tree below the bootstrap, and each leaf is a branch head. A branch head is abandoned when a revision on a verified branch carries a continuation that names its number and its digest. One remaining head is the history. Several remaining heads are a fork.
- A revision record that does not verify is reported with its number, its digest and the reason.

## Claims

```
withoutWitness: Latest visible verified revision, consistent with what this device saw before.
withWitness: As [FreshnessWitness](./FreshnessWitness.md#freshness-witness) states.
reader: Latest visible verified revision in the given sources, unless a checkpoint proves more, which the owner saved or a source holds.
```
