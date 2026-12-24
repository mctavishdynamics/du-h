# Revocation

## Description

How the owner removes a device or a worker, what stops at once, what stays usable until it expires, and what the removed device keeps.

## Revoking

- One catalog revision revokes every current grant of the device.
- In the team-sharing phase, the removal of a person is one revision that revokes every grant whose signed label names that person.
- A device that holds no current grant cannot be revoked, and a device never revokes itself.

## Stops At Once

- The owner device signs a revocation of the [Grants](./Grants.md#grants) entry and publishes it in a catalog revision. No record signed by the device after that revision is valid.
- The service refuses the device's requests, ends its job leases and fences its upload sessions. The one exception is that the device may still read the signed history up to and including the revision that revokes it, so that it can verify its own removal.
- The same revision rotates the access epoch of each affected scope, as [Revocation.rotation](./Revocation.md#rotation) states.
- The removal of an owner device also replaces the owner signing key by a successor in the same revision, because the removed device could sign a grant for itself with the old one.

## Rotation

- The owner device generates a new scope access key and a new catalog key. The revision that records the revocation carries the next access epoch and is itself encrypted with the new catalog key.
- That revision carries the envelope of the new catalog key for the recovery recipient and for the new scope access key.
- The remaining grants stay as they are and are not issued again.
- The envelopes for the remaining devices are at the service before that revision is, so that no device is left without keys. The owner device gives the service one opaque envelope for each remaining grant, its own included, through the operation putEnvelopes of [DeviceProtocol](../protocol/DeviceProtocol.md#device-protocol). Each is made for the unwrapping key of the device of that grant, and holds the scope access keys of the new epoch and of the earlier ones, and for an owner device the owner signing key.
- A device that meets a new epoch in the verified history takes its envelopes from the service. When there are several for one epoch, it tries each. It uses a key of an envelope only when it opens the catalog key of the signed revision, and it keeps the earlier keys to read old versions.
- A rotation whose revision did not commit leaves envelopes that open nothing in the signed history. The next attempt makes new keys and new envelopes, so a device that was given an earlier attempt gains nothing from it.
- A device that finds no such envelope never goes on in the old epoch.

## Usable Until Expiry

- Nothing in v1. Every transfer goes through the service, which refuses the device from the revocation on.

## Retained By Removed Device

- Content it decrypted and keys it held for earlier epochs. It can read old ciphertext that it can still obtain.
- Stronger exclusion from history needs re-encryption of the affected versions under new keys and replacement of their replicas, which the owner can start as a separate maintenance action.
- The signed history up to its own removal, which the service still gives it, and nothing else. A device takes its removal as proven only by the verified history that holds the signed revocation, never by the word of the service.

## Rules

- The device that starts an epoch saves the new keys in its own sealed state before it publishes the revision. When it cannot save them, nothing changes. A lost answer or a stop in between loses no key.
- A device that did not receive the keys of an epoch says so and shows no older state as the present one. An owner device sends the keys of every epoch again: by itself when the service says that a device lacks them, and when the owner asks for it.
- An upload that was open at the removal finishes under the new epoch. A manifest that was made for earlier keys is made again from the segments that are stored, and the service refuses the earlier one.
- The devices view states these effects before the owner confirms.
- A client that finds the revocation of its own last grant in the verified history deletes its keys, its keystore entry and its caches, locks, and says that the vault removed this device. It does this only for a revocation that it verified in the signed history, never because the service says so. Nothing guarantees that a device obeys.
