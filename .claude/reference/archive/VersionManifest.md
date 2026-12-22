# Version Manifest

## Description

The signed record that says exactly how to reconstruct one immutable version from its segments and how to obtain its key.

## Record Type

manifest

## Binds

The vault, the version identifier and the signing device, with the ordered segment list and the key envelopes, under one device signature over the whole encoded record.

## Readable By

Its public part by the service and storage. Its encrypted part by holders of the version key.

## Rules

- A record starts with its record type and format version, which a reader checks before it decodes anything else.
- A reader bounds the size of a record, the count of its entries and the depth of its nesting before it allocates or decodes.
- A signature covers the exact encoded bytes and a context string of the record type, so that a record of one type can never pass as another.
- An unknown field marked critical makes the record unreadable with a clear unsupported format error. An unknown field that is not critical is ignored and kept.
- A record never carries a name, a path, an extension, a MIME type, a plaintext digest or user metadata outside its encrypted part, and its storage object carries none in headers or tags.
- The plaintext lengths add up to the original size. A reader rejects a manifest where they do not.
- An empty file has zero segments, size zero and the digest of empty input. A small file has one segment.
- A manifest becomes part of history only when a committed catalog revision binds its digest.

## Public Part

- Vault and version identifiers, signer device and access epoch.
- For each segment in order: object identifier, ciphertext length and ciphertext digest, so that the service can verify receipts.
- The envelopes of the version key for the scope access key and for the recovery recipient.
- Algorithm identifiers.

## Encrypted Part

- For each segment: plaintext length and plaintext digest.
- The original size and the whole-file digest of the plaintext.
- The window hash index for sparse reads, or a reference to it.
- Source modification time and a content type hint for previews.
