# Replica Inventory

## Description

A record type that is reserved for the mapping from object identities to the places that hold them, with the digest and coverage of each copy.

## Record Type

inventory

## Binds

For each object, its identity, its ciphertext digest and the revision up to which the replica covers history. Locators are hints that the digest makes safe to follow.

## Readable By

Holders of the vault catalog key and the recovery recipient. Its locators are also known to the service.

## Rules

- A record starts with its record type and format version, which a reader checks before it decodes anything else.
- A reader bounds the size of a record, the count of its entries and the depth of its nesting before it allocates or decodes.
- A signature covers the exact encoded bytes and a context string of the record type, so that a record of one type can never pass as another.
- The digest of a record covers all of its bytes, its signatures included.
- An unknown field marked critical makes the record unreadable with a clear unsupported format error. An unknown field that is not critical is ignored and kept.
- A record never carries a name, a path, an extension, a MIME type, a plaintext digest or user metadata outside its encrypted part, and its storage object carries none in headers or tags.
- No version 1 writer writes an inventory, and no revision refers to one. A reader counts the inventories that it finds and ignores them.
- An object read from any place counts only when its digest matches. A root copied to a new bucket works by remapping the locator prefix, without changing any authenticated record.
- An inventory names the target and the object key.
- A replica is discoverable from its own root without the primary, and without an inventory, because every root uses the same object keys.
