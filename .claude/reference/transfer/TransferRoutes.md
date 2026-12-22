# Transfer Routes

## Description

The data paths of one logical transfer. Every route carries the same ciphertext layout, journal and completion rules, so a transfer can change route without a new key or a plaintext handoff.

## Routes

```
relay: The universal path and the first one built. The client sends ciphertext to the service, which streams it to storage within a bounded buffer. The relay cannot inspect originals or create keys.
directS3: Preferred for a target whose capability report qualifies it and where a measurement shows a benefit. The service issues a narrow grant per object or range.
independentRecovery: Read-only storage credentials or a raw copy, used by the reader without any service.
```

## Direct Grants

- A grant names one object and operation, the expected length and the ciphertext checksum where the provider supports it, and lasts at most the storage grant lifetime of [TransferDefaults](./TransferDefaults.md#transfer-defaults).
- Grants are never logged, journaled or reused as checkpoints. A new one is requested when needed.
- A direct write goes to a staging key. Before commit, the service promotes the verified bytes to an immutable location that only it can write, or pins an immutable provider version where the target proved support. Without either, the target uses the relay.
- Interactive clients never receive bucket-wide credentials.
- Direct browser routes need CORS and exposed headers qualified without widening bucket access.

## Rules

- Receipts and confirmed segments carry over when the route changes.
- Every sender is tested to send only ciphertext on every route, including browser fallbacks.
- Targets and their capability reports come from [StorageTargets](../storage/StorageTargets.md#storage-targets).

## Transport

HTTPS with persistent connections. Ciphertext reads support HTTP ranges, validators, 206 and 416; the mapping of plaintext bytes to ranges stays in the client. tus remains an integration option that would still leave manifests, download journals and publication to the product.
