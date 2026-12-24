# Media Sidecar

## Description

An encrypted derivative of one version, such as a thumbnail, a poster, a playback proxy or, once content is indexed, a search index fragment.

## Record Type

sidecar

## Binds

The vault, the sidecar identifier, the source version and the digest of its manifest, the recipe identifier and version, the output role and whether it is provisional, the signer device, the creation time and the key of the job that made it, with the envelopes of a fresh rendition key and the encrypted content, under the signature of a device whose grant includes derive for that scope.

## Readable By

Holders of the rendition key, which is wrapped for the scope access key.

## Rules

- A record starts with its record type and format version, which a reader checks before it decodes anything else.
- A reader bounds the size of a record, the count of its entries and the depth of its nesting before it allocates or decodes.
- A signature covers the exact encoded bytes and a context string of the record type, so that a record of one type can never pass as another.
- The digest of a record covers all of its bytes, its signatures included.
- An unknown field marked critical makes the record unreadable with a clear unsupported format error. An unknown field that is not critical is ignored and kept.
- A record never carries a name, a path, an extension, a MIME type, a plaintext digest or user metadata outside its encrypted part, and its storage object carries none in headers or tags.
- The original remains recoverable when every derivative is missing. The recovery reader ignores sidecars.
- A sidecar is published only into the derivative namespace of its source version.
- A sidecar carries exactly one signature.
- The provisional flag is reserved for a sidecar that is bound to a pending upload. A version 1 writer always writes 0. A reader accepts 0 and 1 and rejects any other value.

## Content

The content type, the width and the height in pixels, and the payload bytes.
