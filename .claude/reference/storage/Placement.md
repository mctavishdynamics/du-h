# Placement

## Description

How new versions are routed to [StorageTargets](./StorageTargets.md#storage-targets) within one logical namespace, and how capacity limits move routing without reorganizing the tree. In v1 the first target takes every new version and the others hold copies.

## Phase

deferred

## Rules

- A folder can name a target policy or inherit one. The client turns the policy into an opaque routing instruction for each upload; paths are never object keys.
- At the capacity warning of [Observability](../operations/Observability.md#observability), counting retained versions, trash and in-flight reservations, the service routes new versions to another configured target.
- A version is placed whole on one target when the target has room for it; otherwise placement assigns its objects to targets explicitly and records each in the replica inventory.
- Permanent data, staging ciphertext and disposable caches have separate quotas on each server disk.
- Adding buckets does not raise per-source-address limits of a provider; the scheduler respects both.
- The coordinator and relay run near the primary bucket. Free internal traffic is verified on the actual route at deployment.

## Format

The archive format keeps the operation that sets the policy of a folder, with its fixtures, and every reader reads it. No client of v1 writes it.
