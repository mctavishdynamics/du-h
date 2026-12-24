# Placement

## Description

How new versions are routed to [StorageTargets](./StorageTargets.md#storage-targets) within one logical namespace, and how capacity limits move routing without reorganizing the tree.

## Rules

- A folder can name a target policy or inherit one. The client turns the policy into an opaque routing instruction for each upload; paths are never object keys.
- At 80 percent of a target's capacity in bytes or in objects, counting retained versions, trash and in-flight reservations, the service alerts the owner and routes new versions to another configured target.
- A version is placed whole on one target when the target has room for it; otherwise placement assigns its objects to targets explicitly and records each in the replica inventory.
- Permanent data, staging ciphertext and disposable caches have separate quotas on each server disk.
- Adding buckets does not raise per-source-address limits of a provider; the scheduler respects both.
- The coordinator and relay run near the primary bucket. Free internal traffic is verified on the actual route at deployment.
- While one target takes every new version, nothing is routed elsewhere. Below a reserve of free space the service refuses new uploads with a clear reason, and still takes the changes that need no new objects, so that the owner can purge and the database on the same disk goes on.

## Thresholds

```
capacityAlertPercent: 80
```
