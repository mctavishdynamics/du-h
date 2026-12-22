# Migration

## Description

How the existing OpenCloud deployment with rclone crypt storage moves into a vault without the operator ever learning the old password.

## Steps

- Isolate the old storage as a read-only source.
- Inventory files through a supported logical export that keeps names and ownership.
- On a trusted migration endpoint, decrypt the old archive with rclone read-only and upload through the normal [UploadContract](../transfer/UploadContract.md#upload-contract), which encrypts with the vault format before anything leaves.
- Import a representative subset first, compare counts, sizes and independently read hashes, and test a clean restore with the reader.
- Import the rest, then reconcile the final changes.
- Keep the old data and keys until the new primary and the backup both pass, and treat old backups as immutable until the rollback window closes.

## Rules

- The operator never receives the rclone password.
- Migration is rate-limited, journals completed work, and has a dry run that can repeat.
- Old share links, versions and access lists are checked separately; nothing is migrated silently.
