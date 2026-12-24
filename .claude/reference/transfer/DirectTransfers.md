# Direct Transfers

## Description

Transfers between a client and a storage target without the relay. They add grants, staging keys and a second path to test, so they wait until a measurement shows that the relay is the bottleneck.

## Phase

deferred

## Route

Used for a target whose capability report qualifies it. The service issues a narrow grant per object or range.

## Operations

```
requestWriteGrant:
  needs: Session, segment index, attempt and object identifiers, length and checksum.
  returns: A grant for one staging key, with its expiry.
confirmDirect:
  needs: Session, segment index and attempt identifier.
  returns: The receipt after the service verified and promoted the bytes.
```

## Grants

- A grant names one object and operation, the expected length and the ciphertext checksum where the provider supports it, and lasts at most the storage grant lifetime of [TransferDefaults](./TransferDefaults.md#transfer-defaults).
- Grants are never logged, journaled or reused as checkpoints. A new one is requested when needed.
- A direct write goes to a staging key. Before commit, the service promotes the verified bytes to an immutable location that only it can write, or pins an immutable provider version where the target proved support. Without either, the target uses the relay.
- Interactive clients never receive bucket-wide credentials.
- Direct browser routes need CORS and exposed headers qualified without widening bucket access.

## Rules

- Receipts and confirmed segments carry over when the route changes, and a transfer falls back to the relay when a grant expires or fails.
- They are enabled only by capability flags from provider contract tests, and the owner console shows capability warnings first.
