# Placement

## Description

How new versions are routed to [StorageTargets](./StorageTargets.md#storage-targets) within one logical namespace, and how capacity limits move routing without reorganizing the tree.

## Modes

- Without a choice of the operator every target holds everything. The first target takes every new version, the others hold copies, and each alone restores a vault.
- The operator can choose to spread the objects, with the number of targets that keep each object. No target alone then restores a vault, and a restore takes every target that holds a part. The signed records still go to every target.
- The service never spreads objects by itself, and it says on the page Storage and copies which targets hold a part.
- After a return to the first way the service copies everything to every target, and says until then what is missing where.

## Rules

- A folder can name a target policy or inherit one. The client turns the policy into a routing instruction for each upload, which is opaque as to the folder; paths are never object keys.
- At the capacity warning of [Observability](../operations/Observability.md#observability), counting retained versions, trash and in-flight reservations, the service routes new versions to another configured target. This needs spread objects; otherwise the warning is told and nothing else changes.
- An upload keeps the target that was chosen when it began.
- An object with fewer verified copies than it should have gets them from any target that has good bytes, each read back before it counts. An object that stays without them is told to the owner.
- The service refuses to start without a target that has the only copy of an object, until the operator says that this target is lost for good.
- A signed plan that deletes an object deletes every copy, at the targets that the plan names and at the others.
- A version is placed whole on one target when the target has room for it; otherwise placement assigns its objects to targets explicitly and records each in the replica inventory.
- Permanent data, staging ciphertext and disposable caches have separate quotas on each server disk, where the operator sets them.
- An upload that does not fit in the room for staging waits until others have ended. A file that is larger than that room, or that the room for permanent data does not take, is refused with the reason.
- A preview that does not fit in the room for caches is refused, and its file is not affected. Its copy at another target is left out and tried again later.
- Signed records never wait for room.
- The owner sees how much of each room is used, and hears of one that fills.
- Adding buckets does not raise per-source-address limits of a provider; the scheduler respects both.
- The coordinator and relay run near the primary bucket. Free internal traffic is verified on the actual route at deployment.

## Folders

- An owner device names the targets for the new versions of a folder, in the order of preference, in the browser, the window or on the command line. A folder that names none follows the one above it, and the top folder names none.
- The policy is a signed operation of the archive format. Every reader reads it, and no restore needs it.
- A client sends the identifiers of these targets with each upload and nothing about the folder.
- The policy is a preference. At the capacity warning or without the target the version goes to another one, and an upload never fails for it.
- Versions that exist stay where they are.
- Where every target holds everything the policy has no effect, and the clients say so.
