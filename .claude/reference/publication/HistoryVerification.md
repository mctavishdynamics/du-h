# History Verification

## Description

How clients and the reader authenticate history from the pinned trust anchor, detect rollback and forks, and limit what they claim about freshness.

## Client State

- Each client keeps, per vault, the pinned trust anchor and its last verified head: the revision number and its digest, with the time it verified it.
- The desktop keeps this state in its journal. A browser keeps it in browser storage, which can be lost, so a browser is the weakest observer.

## Rules

- A client accepts a new head only after it verified every [CatalogRevision](../archive/CatalogRevision.md#catalog-revision) from its last head to the new one: the chain of predecessor digests, each signature and each signer's authority at that revision.
- In one session a client asks only for revisions from its last one on, that one included, and for manifests that it does not hold. When the service no longer shows that last revision with the same digest, the client reads everything again before it judges the history. It never verifies the same signed bytes twice in a session.
- A smaller head, or one that does not extend the last verified head, is an error and never a state to fall back to. The client stops writing to the vault and shows a security warning with both revision numbers and the time it verified its own.
- Two valid revisions on one predecessor are a fork. Clients stop automatic advancement and show both branches until an owner resolves it through [HistoryContinuation](./HistoryContinuation.md#history-continuation).
- A new or reset device trusts the history it receives first. It tells the user that it has not seen this vault before and that changes made before now could not be checked against an earlier view.
- A failed consistency check is shown at once. A head that cannot be fetched is shown as offline; after 24 hours online without a verified refresh, the client shows that the history could not be checked since the last verified time, as a security warning.
- Authenticated encryption and valid signatures alone never prove that a head is the latest.

## Claims

```
withoutWitness: Latest visible verified revision, consistent with what this device saw before.
withWitness: As [FreshnessWitness](./FreshnessWitness.md#freshness-witness) states.
reader: Latest visible verified revision in the given sources, unless a checkpoint proves more.
```
