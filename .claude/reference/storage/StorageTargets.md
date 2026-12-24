# Storage Targets

## Description

The places that hold encrypted objects: private S3-compatible buckets and server-local directories, each named by an entry of the configuration of the service.

## Fields

```
targetId: Immutable opaque identifier.
kind: S3-compatible or server-local.
endpoint: Endpoint and region, or the root directory.
bucket: Bucket and prefix, for S3.
credentials: The minimum the service needs for its assigned tasks, kept in the service secrets, never in records or logs.
deletionCredentials: Optional, for S3. Separate credentials that the service uses for deletions only.
```

## Capabilities

- The entry states the one capability that the service needs to know: whether the provider refuses a write to an existing key. The operator sets it.
- A target without that capability uses the safe path of [StorageAdapter](../protocol/StorageAdapter.md#storage-adapter). Every target is reached through the relay, and every write is verified by a read back.
- [ProviderContractTests](../qualification/ProviderContractTests.md#provider-contract-tests) qualify a provider outside the running service. The service stores no report, no availability and no capacity limit of a target.

## Rules

- The service reaches every target through [StorageAdapter](../protocol/StorageAdapter.md#storage-adapter).
- Hetzner Object Storage is the first S3 provider; its limits are in [HetznerLimits](./HetznerLimits.md#hetzner-limits).
- A target with expired credentials pauses the work that depends on it and shows the reason with the state of the target. Clients keep their queues.
- rclone and file system mounts are never in the live data path. rclone serves only the read-only import of the old crypt archive and optional ciphertext copying.
