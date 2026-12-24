# Version Manifest

## Description

The signed record that says exactly how to reconstruct one immutable version from its segments and how to obtain its key.

## Record Type

manifest

## Binds

The vault, the version identifier and the signing device, with the ordered segment list, the key envelopes and the encrypted secret part, under one device signature over the whole encoded record.

## Readable By

Its public part by the service and storage. Its encrypted part by holders of the version key.

## Rules

- A record starts with its record type and format version, which a reader checks before it decodes anything else.
- A reader bounds the size of a record, the count of its entries and the depth of its nesting before it allocates or decodes.
- A signature covers the exact encoded bytes and a context string of the record type, so that a record of one type can never pass as another.
- The digest of a record covers all of its bytes, its signatures included.
- An unknown field marked critical makes the record unreadable with a clear unsupported format error. An unknown field that is not critical is ignored and kept.
- A record never carries a name, a path, an extension, a MIME type, a plaintext digest or user metadata outside its encrypted part, and its storage object carries none in headers or tags.
- The secret part describes the same number of segments as the public part. A reader rejects a manifest where they differ.
- A reader rejects a manifest whose algorithm identifier is not the one it knows, with an unsupported format error.
- The plaintext lengths add up to the original size. A reader rejects a manifest where they do not.
- A reader rejects a manifest where a plaintext length exceeds the maximum segment size of the format, a segment of a non-empty file is empty, or a segment ciphertext length exceeds the largest segment object of the format.
- An empty file has zero segments, size zero and the digest of empty input. A small file has one segment.
- The window size is a power of two within the limits of the published format, and the window hash index has one digest per window of plaintext. A reader rejects a manifest that breaks either.
- A manifest becomes part of history only when a committed catalog revision binds its digest.
- The signer of a manifest holds the contribute capability over the vault scope at the revision that commits the version, under the rules of [Grants](../keys/Grants.md#grants). A reader rejects a manifest of a device without that capability, and a manifest that names another vault.
- A reader that finds no manifest of a version in any source reports missing objects. A version whose committing revision is not in the verified history is invalid.
- A reader opens the version key from the envelopes of the manifest, or from a supplementary [KeyEnvelopeRecord](./KeyEnvelopeRecord.md#key-envelope-record) that names the manifest as its owner, with the scope access key of the scope of the manifest and the epoch of the envelope, or with the recovery identity of the epoch of the envelope. When no key of the reader opens an envelope, the reader reports a wrong key that names the recovery epochs that the manifest wraps the key for.

## Public Part

- Vault, version and scope identifiers, signer device, access epoch and recovery epoch.
- For each segment in order: object identifier, ciphertext length and ciphertext digest, so that the service can verify receipts.
- The envelopes of the version key for the scope access key and for the recovery recipient.
- The algorithm identifier of the format, [FormatQualification.candidates.algorithmIdentifier](./FormatQualification.md#candidates).

## Encrypted Part

- For each segment: plaintext length and plaintext digest.
- The original size and the whole-file digest of the plaintext.
- The window size and the window hash index, one digest per window of plaintext, for sparse reads.
- Source modification time and a content type hint for previews.

## Content Type Hint

- The writer chooses the hint from the extension of the name that it uploads, without case, and leaves it empty for a name without an extension or with another one.
- jpg and jpeg give image/jpeg, png gives image/png, gif gives image/gif, webp gives image/webp, heic gives image/heic, heif gives image/heif, avif gives image/avif, mp4 and m4v give video/mp4, mov gives video/quicktime, mkv gives video/x-matroska, pdf gives application/pdf, and txt and md give text/plain.
- A reader treats the hint as advice about a preview and never as a rule about the content.
