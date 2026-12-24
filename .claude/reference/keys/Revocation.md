# Revocation

## Description

How the owner removes a device or a worker, what stops at once, what stays usable until it expires, and what the removed device keeps.

## Revoking

- One catalog revision revokes every current grant of the device.
- A device that holds no current grant cannot be revoked, and a device never revokes itself.

## Stops At Once

- The owner device signs a revocation of the [Grants](./Grants.md#grants) entry and publishes it in a catalog revision. No record signed by the device after that revision is valid.
- The service refuses the device's requests, ends its job leases and fences its upload sessions. The one exception is that the device may still read the signed history up to and including the revision that revokes it, so that it can verify its own removal.
- The same revision rotates the access epoch of each affected scope, as [Revocation.rotation](./Revocation.md#rotation) states.

## Rotation

- The owner device generates a new scope access key and a new catalog key. The revision that records the revocation carries the next access epoch, one more than the previous one, and is itself encrypted with the new catalog key.
- That revision carries the envelope of the new catalog key for the recovery recipient and for the new scope access key. A rotation writes no other record.
- The remaining grants stay as they are and are not issued again.
- Before it commits, the owner device gives the service one opaque envelope for each remaining grant, its own included, through the operation putEnvelopes of [DeviceProtocol](../protocol/DeviceProtocol.md#device-protocol). The envelope is made for the unwrapping key of the device of that grant. It holds the scope access key of the new epoch and those of the earlier epochs.
- A device that meets a new epoch in the verified history takes its envelopes from the service. When there are several for one epoch, it tries each. It accepts only a scope access key that opens the catalog key envelope in the signed revision, and it keeps the earlier keys to read old versions.
- A rotation whose revision did not commit leaves envelopes that open nothing in the signed history. The next attempt makes new keys and new envelopes, so a device that was given an earlier attempt gains nothing from it.
- A device that finds no such envelope stops writing and says that an owner device must be online. It never goes on in the old epoch.

## Usable Until Expiry

- Nothing in v1. Every transfer goes through the service, which refuses the device from the revocation on.

## Retained By Removed Device

- Content it decrypted and keys it held for earlier epochs. It can read old ciphertext that it can still obtain.
- Stronger exclusion from history needs re-encryption of the affected versions under new keys and replacement of their replicas, which the owner can start as a separate maintenance action.
- A version whose manifest was sealed before the rotation keeps the old epoch, even when its revision commits later. The removed device can read it when it obtains the ciphertext.

## Rules

- The devices view states these effects before the owner confirms.
- A client that finds the revocation of its own last grant in the verified history deletes its keys, its keystore entry and its caches, locks, and says that the vault removed this device. It does this only for a revocation that it verified in the signed history, never because the service says so. Nothing guarantees that a device obeys.
