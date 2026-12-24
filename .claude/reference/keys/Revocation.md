# Revocation

## Description

How the owner removes a device or a worker, what stops at once, what stays usable until it expires, and what the removed device keeps.

## Stops At Once

- The owner device signs a revocation of the [Grants](./Grants.md#grants) entry and publishes it in a catalog revision. No record signed by the device after that revision is valid.
- The service ends the device's sessions, refuses its requests, ends its job leases and fences its upload sessions.
- The owner device rotates the access epoch of each affected scope: it generates new scope access and catalog keys, wraps them for the remaining grants and the recovery recipient, and new versions use them. The revocation and the new epoch are one revision.
- The envelopes for the remaining devices are at the service before that revision is, so that no device is left without keys. A device uses a key of an envelope only when it opens the catalog key of the signed revision.
- The removal of an owner device also replaces the owner signing key by a successor in the same revision, because the removed device could sign a grant for itself with the old one.

## Usable Until Expiry

- Signed storage grants already issued, until their expiry of at most the grant lifetime of [TransferDefaults](../transfer/TransferDefaults.md#transfer-defaults).

## Retained By Removed Device

- Content it decrypted and keys it held for earlier epochs. It can read old ciphertext that it can still obtain.
- Stronger exclusion from history needs re-encryption of the affected versions under new keys and replacement of their replicas, which the owner can start as a separate maintenance action.

## Rules

- The device that starts an epoch saves the new keys in its own sealed state before it publishes the revision. When it cannot save them, nothing changes. A lost answer or a stop in between loses no key.
- A device that did not receive the keys of an epoch says so and shows no older state as the present one. An owner device sends the keys of every epoch again: by itself when the service says that a device lacks them, and when the owner asks for it.
- An upload that was open at the removal finishes under the new epoch. A manifest that was made for earlier keys is made again from the segments that are stored, and the service refuses the earlier one.
- The devices view states these effects before the owner confirms.
- The client asks a revoked device to delete its keys and caches when it next connects. Nothing guarantees that a device obeys.
