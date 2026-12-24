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
capacityLimits: Maximum bytes that the target may hold, for the capacity warning.
credentials: The minimum the service needs for its assigned tasks, kept in the service secrets, never in records or logs.
capabilityReport: The result and date of the provider contract tests for this target.
```

## Capabilities

- Streaming lengths, content checksums, ranges, pagination, read-after-write, visibility after a timeout, error mapping, version identifiers, conditional writes, CORS, retention and exact deletion. Each is a flag with the date it was tested.
- A target without a needed capability uses the safe path, such as verification by read back instead of provider checksums.

## Rules

- The service reaches every target through [StorageAdapter](../protocol/StorageAdapter.md#storage-adapter).
- A target gets a mark of its own when it is first used: a small object with its identifier and a random value, which the service also keeps in its database. A target that does not show its mark is away: a disk that is not mounted or a wrong bucket never counts as empty, and nothing is written to it. The mark is not part of the archive format, and readers ignore it.
- Hetzner Object Storage is the first S3 provider; its limits are in [HetznerLimits](./HetznerLimits.md#hetzner-limits).
- A target with expired credentials pauses the work that depends on it and tells the owner, as [Observability](../operations/Observability.md#observability) describes. The page Storage and copies of an owner device names the target. Clients keep their queues.
- The first target takes every new version, and every other one holds a copy.
- Below a reserve of free space the service refuses new uploads with a clear reason, and still takes the changes that need no new objects, so that the owner can purge and the database on the same disk goes on.
- rclone and file system mounts are never in the live data path. rclone serves only the read-only import of the old crypt archive and optional ciphertext copying.
