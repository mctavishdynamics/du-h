# Key Envelope Record

## Description

A supplementary signed envelope that wraps an existing version key or catalog key for another recipient, written by recovery key rotation only.

## Record Type

envelope

## Binds

The vault, the key's owner record and its digest, the recipient and its epoch, the signer device, under an owner device signature.

## Readable By

The recipient of the envelope.

## Rules

- A record starts with its record type and format version, which a reader checks before it decodes anything else.
- A reader bounds the size of a record, the count of its entries and the depth of its nesting before it allocates or decodes.
- A signature covers the exact encoded bytes and a context string of the record type, so that a record of one type can never pass as another.
- The digest of a record covers all of its bytes, its signatures included.
- An unknown field marked critical makes the record unreadable with a clear unsupported format error. An unknown field that is not critical is ignored and kept.
- A record never carries a name, a path, an extension, a MIME type, a plaintext digest or user metadata outside its encrypted part, and its storage object carries none in headers or tags.
- The record that owns the key is named by its digest.
- An access epoch rotation writes no such record. Its catalog key envelopes travel in the revision that carries the new epoch, as [Revocation.rotation](../keys/Revocation.md#rotation) states.
