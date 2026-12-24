# Device Loss

## Description

What happens when devices are lost, when the account is reset, and how an owner without any owner device starts again from a recovered archive.

## Some Owner Device Survives

The owner revokes the lost device, as revocation describes, and pairs a replacement through [DevicePairing](./DevicePairing.md#device-pairing).

## Account Reset

A password or identity-provider reset restores the account only. It restores no key, no grant and no device. Devices that are still enrolled keep working after they sign in again.

## No Owner Device Survives

- The owner restores offline with the [RecoveryKit](./RecoveryKit.md#recovery-kit) and the reader.
- To resume normal operation, the owner creates a fresh vault with a new owner authority and imports the verified restored content into it. The old vault stays read-only. Nothing infers a new trusted signer from an account reset.
- The import follows [RecoveredImport](../recovery/RecoveredImport.md#recovered-import): it reads the old archive with the kit, writes no plaintext to the disk, and keeps the version history that the reader recovered as history of the new vault, labelled as imported.
- Old sessions, tokens, worker enrolments and shares are never restored automatically.

## Rules

- The client never offers a path from a password reset to key material, and its texts say so where a reset is offered.
