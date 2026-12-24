# Data Segment

## Description

One independently retrievable and independently authenticated piece of encrypted file content.

## Record Type

segment

## Binds

Its plaintext to the version key through one fresh encryption operation of the selected container. Its place in the file is bound by the manifest, not by the segment.

## Readable By

Holders of the version key: devices of the scope and the recovery recipient.

## Rules

- A record starts with its record type and format version, which a reader checks before it decodes anything else.
- A reader bounds the size of a record, the count of its entries and the depth of its nesting before it allocates or decodes.
- A signature covers the exact encoded bytes and a context string of the record type, so that a record of one type can never pass as another.
- The digest of a record covers all of its bytes, its signatures included.
- An unknown field marked critical makes the record unreadable with a clear unsupported format error. An unknown field that is not critical is ignored and kept.
- A record never carries a name, a path, an extension, a MIME type, a plaintext digest or user metadata outside its encrypted part, and its storage object carries none in headers or tags.
- Its object key is unique and random. A retry of the same attempt resends the identical ciphertext to the same key.
- Changed input, or sealed bytes that were lost before confirmation, get a fresh encryption operation and a new object key.
- Its plaintext length is at most the maximum segment size of the format, so a reader can bound memory before it reads.
- A data segment carries no signature. The manifest binds its bytes: a reader checks the record's length and digest against the manifest before it decodes the frame, and rejects a segment that carries a signature.
- A reader that decrypts a whole segment checks the plaintext length and the plaintext digest against the [VersionManifest](./VersionManifest.md#version-manifest) before it uses the plaintext, and reports a difference as damaged ciphertext.
