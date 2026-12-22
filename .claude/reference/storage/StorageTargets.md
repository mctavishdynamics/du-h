# Storage Targets

## Description

The places that hold encrypted objects: private S3-compatible buckets and server-local directories, each described by a record and a tested capability report.

## Fields

```
targetId: Immutable opaque identifier.
kind: S3-compatible or server-local.
endpoint: Endpoint and region, or the root directory.
bucket: Bucket and prefix, for S3.
availability: Active, read-only, draining or retired.
capacityLimits: Maximum bytes and maximum objects that placement may use.
credentials: The minimum the service needs for its assigned tasks, kept in the service secrets, never in records or logs.
capabilityReport: The result and date of the provider contract tests for this target.
```

## Capabilities

- Streaming lengths, content checksums, ranges, pagination, read-after-write, visibility after a timeout, error mapping, version identifiers, conditional writes, CORS, retention and exact deletion. Each is a flag with the date it was tested.
- A target without a needed capability uses the safe path: the relay instead of direct transfers, and verification by read back instead of provider checksums.

## Rules

- The service reaches every target through [StorageAdapter](../protocol/StorageAdapter.md#storage-adapter).
- Hetzner Object Storage is the first S3 provider; its limits are in [HetznerLimits](./HetznerLimits.md#hetzner-limits).
- A target with expired credentials pauses the work that depends on it and shows the reason in the owner console. Clients keep their queues.
- rclone and file system mounts are never in the live data path. rclone serves only the read-only import of the old crypt archive and optional ciphertext copying.
