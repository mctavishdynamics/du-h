# Storage Targets

## Description

The places that hold encrypted objects: private S3-compatible buckets and server-local directories, each named by an entry of the configuration of the service.

## Fields

```
targetId: Immutable opaque identifier.
kind: S3-compatible or server-local.
endpoint: Endpoint and region, or the root directory.
bucket: Bucket and prefix, for S3.
state: Active, read-only, draining or retired, set by the operator. Active is what an entry without a state is.
capacityLimits: Maximum bytes that a bucket may hold, for the capacity warning. The size of a server-local target is that of its disk.
credentials: The minimum the service needs for its assigned tasks, kept in the service secrets, never in records or logs.
deletionCredentials: Optional, for S3. Separate credentials that the service uses for deletions only.
```

## Capabilities

- The entry states the one capability that the service needs to know: whether the provider refuses a write to an existing key. The operator sets it.
- A target without that capability uses the safe path of [StorageAdapter](../protocol/StorageAdapter.md#storage-adapter). Every target is reached through the relay, and every write is verified by a read back.
- [ProviderContractTests](../qualification/ProviderContractTests.md#provider-contract-tests) qualify a provider beside the running service. The operator starts them, and the service keeps the last report of a target with its date.
- The report has a flag for each of streaming lengths, content checksums, ranges, pagination, read after write, visibility after a timeout, error mapping, version identifiers, conditional writes, CORS, retention and exact deletion. A flag says yes, no or that it was not tested, and whether the service needs it.
- The page Storage and copies shows the report. A target without one, or whose endpoint or bucket is another one since, is shown as not tested.
- A report changes nothing in what the service does with a target.

## Rules

- The service reaches every target through [StorageAdapter](../protocol/StorageAdapter.md#storage-adapter).
- A target gets a mark of its own when it is first used: a small object with its identifier and a random value, which the service also keeps in its database. A target that does not show its mark is away: a disk that is not mounted or a wrong bucket never counts as empty, and nothing is written to it. The mark is not part of the archive format, and readers ignore it.
- Hetzner Object Storage is the first S3 provider; its limits are in [HetznerLimits](./HetznerLimits.md#hetzner-limits).
- A target with expired credentials pauses the work that depends on it and tells the owner, as [Observability](../operations/Observability.md#observability) describes. The page Storage and copies of an owner device names the target. Clients keep their queues.
- The first target takes every new version, and every other one holds a copy, unless the operator spreads the objects, as [Placement](./Placement.md#placement) describes.
- The service counts the bytes and objects that each target holds, and the page Storage and copies shows them.
- Below a reserve of free space the service refuses new uploads with a clear reason, and still takes the changes that need no new objects, so that the owner can purge and the database on the same disk goes on.
- rclone and file system mounts are never in the live data path. rclone serves only the read-only import of the old crypt archive and optional ciphertext copying.

## States

- An active target takes new objects and records.
- A read-only target keeps what it has, counts as a copy of it and gets nothing new. The service still deletes there what a signed plan deletes.
- A draining target is to go. Its copies do not count any more, so what it has gets its copies at the others, and it gives up nothing before that.
- A drain is complete when each object of the target has as many verified copies at the others as before, or as many as the operator asks for, when every active target has all records, and when each target that stays was read back in whole after that and the check found no loss. Until then the owner sees what it waits for. Before that no stored object anywhere may wait for a copy, because a stop can leave a copy at the target that the service did not note.
- A retired target is not asked for anything any more. One that is retired before its drain is complete is drained first.
- The first target is always active. Another one is written first before the former one is drained.
- The service deletes nothing at a target because it goes. The operator erases it.
