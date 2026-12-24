# Media Sidecar

## Description

An encrypted derivative of one version, such as a thumbnail, a poster, a playback proxy or a search index fragment.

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
- The provisional flag is 1 only in the preview of a pending upload, as the section provisional says, and 0 in every sidecar of a version. A reader accepts 0 and 1 and rejects any other value.

## Content

The content type, the width and the height in pixels, and the payload bytes.

## Provisional

- The preview of a pending upload has a recipe and a role of its own, `upload-preview`. In place of the source version it names the version that the upload will make, and in place of the digest of a manifest, which does not exist yet, a digest of the operation of the upload. No manifest has that digest, so no client takes the record for a derivative of a saved version, also one that knows nothing of provisional sidecars.
- Its encrypted content holds the operation, the folder, the name, the size and one picture of the thumbnail size.
- It is no object of the archive. The service keeps it with the open upload, apart from the sidecars of versions, copies it to no storage target, and deletes it in the moment in which the upload is committed, canceled, fenced or expired.
- The service takes it only from the device that owns the upload, with the flag set, bound to that upload, and signed by a key that holds read, contribute and derive. It takes no sidecar with the flag for a stored version.
- A client shows it only when the signature verifies, the signer holds read, contribute and derive at the verified head and was never revoked, the binding is that of the operation inside, and its catalog does not have the version yet. It always says that the preview is provisional.
