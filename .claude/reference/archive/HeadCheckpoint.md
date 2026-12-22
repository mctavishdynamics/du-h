# Head Checkpoint

## Description

A signed statement that a vault's history had a given head at a given time, with optional cosignatures of independent witnesses. It is the only record that can support a claim of freshness.

## Record Type

checkpoint

## Binds

The vault, the revision number and its digest, and the time of signing, under an owner device signature, plus each cosignature by a witness key that a signed catalog revision pinned.

## Readable By

Anyone. It holds no secret.

## Rules

- A record starts with its record type and format version, which a reader checks before it decodes anything else.
- A reader bounds the size of a record, the count of its entries and the depth of its nesting before it allocates or decodes.
- A signature covers the exact encoded bytes and a context string of the record type, so that a record of one type can never pass as another.
- An unknown field marked critical makes the record unreadable with a clear unsupported format error. An unknown field that is not critical is ignored and kept.
- A record never carries a name, a path, an extension, a MIME type, a plaintext digest or user metadata outside its encrypted part, and its storage object carries none in headers or tags.
- A witness cosigns only a checkpoint that extends the last one it cosigned for that vault.
- A checkpoint kept outside the archive, such as a file the owner saved, is an optional input of the reader, never a required one.
