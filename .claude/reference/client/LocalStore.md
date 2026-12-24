# Local Store

## Description

One directory that holds the storage root of a vault for a client that writes with no service. It keeps the objects of [ArchiveFormat](../archive/ArchiveFormat.md#archive-format) as files below the directory, under their keys.

## Rules

- The directory is created when it does not exist, and a write creates the folders of its key.
- A write never replaces an object. Bytes written again at a key that already holds the same bytes are the same write attempt and succeed. Other bytes at that key are refused, and the object stays as it was.
- An object becomes visible only when its bytes are complete on the disk. The store writes a temporary file in the folder of the key, syncs it, and links it to the key, so that an existing object is never replaced and a crash leaves no object or the whole object.
- The vault names the directory as the location of its storage root, and a recovery kit of [RecoveryKit](../keys/RecoveryKit.md#recovery-kit) carries the directory as a location hint.
- A reader of [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader) reads the directory as one source of the vault.
