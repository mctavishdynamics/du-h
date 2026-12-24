# Revocation

## Description

How the owner removes a device or a worker, what stops at once, what stays usable until it expires, and what the removed device keeps.

## Revoking

- One catalog revision revokes every current grant of the device.
- A device that holds no current grant cannot be revoked, and a device never revokes itself.

## Stops At Once

- The owner device signs a revocation of the [Grants](./Grants.md#grants) entry and publishes it in a catalog revision. No record signed by the device after that revision is valid.
- The service ends the device's sessions, refuses its requests, ends its job leases and fences its upload sessions.
- The owner device rotates the access epoch of each affected scope: it generates new scope access and catalog keys, wraps them for the remaining grants and the recovery recipient, and new versions use them.

## Usable Until Expiry

- Signed storage grants already issued, until their expiry of at most the grant lifetime of [TransferDefaults](../transfer/TransferDefaults.md#transfer-defaults).

## Retained By Removed Device

- Content it decrypted and keys it held for earlier epochs. It can read old ciphertext that it can still obtain.
- Stronger exclusion from history needs re-encryption of the affected versions under new keys and replacement of their replicas, which the owner can start as a separate maintenance action.

## Rules

- The devices view states these effects before the owner confirms.
- The client asks a revoked device to delete its keys and caches when it next connects. Nothing guarantees that a device obeys.
