# Replica Inventory

## Description

The mapping from object identities to the places that hold them, with the digest and coverage of each copy, so a reader can find every object across buckets and relocated copies.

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
- An object read from any locator counts only when its digest matches. A root copied to a new bucket works by remapping the locator prefix, without changing any authenticated record.
- Each inventory names the target, the object key and the provider version where one applies.
- A replica is discoverable from its own root without the primary.
