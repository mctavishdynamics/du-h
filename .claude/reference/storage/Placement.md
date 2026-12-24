# Placement

## Description

How new versions are routed to [StorageTargets](./StorageTargets.md#storage-targets) within one logical namespace without reorganizing the tree.

## Rules

- A folder can name a target policy or inherit one. The client turns the policy into an opaque routing instruction for each upload; paths are never object keys.
- The quota of a vault is the only limit of capacity that v1 enforces. The service does not count the bytes or objects of a target, and does not warn before a target is full: a write to a full target fails and the transfer waits.
- When capacity is built, the service alerts the owner at 80 percent of a target's capacity in bytes or in objects, counting retained versions, trash and in-flight reservations, and routes new versions to another configured target.
- A version is placed whole on one target.
- Staging ciphertext lies on the target of its version and counts in the quota of the vault.
- Adding buckets does not raise per-source-address limits of a provider; the scheduler respects both.
- The coordinator and relay run near the primary bucket. Free internal traffic is verified on the actual route at deployment.

## Thresholds

```
capacityAlertPercent: 80
```
