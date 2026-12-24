# Bootstrap Record

## Description

The record at the discovery prefix that lets a reader find a vault and authenticate it against the trust anchor of a recovery kit.

## Record Type

bootstrap

## Binds

The vault identifier, the owner trust anchor, the first recovery recipient with its epoch, the archive format version, the identifier of the first catalog revision, the collision key version of [NodeNames](../names/NodeNames.md#node-names) and the creation time, signed by the owner key.

## Readable By

Anyone with read access to the storage. It holds no secret.

## Rules

- A record starts with its record type and format version, which a reader checks before it decodes anything else.
- A reader bounds the size of a record, the count of its entries and the depth of its nesting before it allocates or decodes.
- A signature covers the exact encoded bytes and a context string of the record type, so that a record of one type can never pass as another.
- The digest of a record covers all of its bytes, its signatures included.
- An unknown field marked critical makes the record unreadable with a clear unsupported format error. An unknown field that is not critical is ignored and kept.
- A record never carries a name, a path, an extension, a MIME type, a plaintext digest or user metadata outside its encrypted part, and its storage object carries none in headers or tags.
- It holds no storage credentials and no location of other roots.
- It is written once, at vault creation, into every recovery root, and copied unchanged to every replica and new root.
- It carries exactly one signature, by the trust anchor.
- The recovery recipient is a valid recipient text. A reader rejects a bootstrap whose recipient is not.
- A reader accepts it only when its trust anchor equals the anchor of the kit and its signature verifies.
