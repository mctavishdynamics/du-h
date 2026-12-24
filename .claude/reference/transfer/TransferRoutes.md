# Transfer Routes

## Description

The data path of a transfer. Every transfer of v1 uses the relay. The ciphertext layout, journal and completion rules do not depend on it, so that [DirectTransfers](./DirectTransfers.md#direct-transfers) could be added without a new key or format.

## Routes

```
relay: The one path between clients and storage. The client sends ciphertext to the service, which streams it to storage within a bounded buffer. The relay cannot inspect originals or create keys.
independentRecovery: Read-only storage credentials or a raw copy, used by the reader without any service.
```

## Rules

- Every sender is tested to send only ciphertext.
- Interactive clients never receive storage credentials for writing.
- Targets and their capability reports come from [StorageTargets](../storage/StorageTargets.md#storage-targets).

## Transport

HTTPS with persistent connections. Ciphertext reads support HTTP ranges, 206 and 416. A read names its exact version and object, which never change, so it needs no validator; the mapping of plaintext bytes to ranges stays in the client. tus remains an integration option that would still leave manifests, download journals and publication to the product.
