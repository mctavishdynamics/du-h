# Protocol Messages

## Description

The messages of protocol version 1 that a device signs: the signature of a request, the signed and encrypted details of a job, and the signed deletion plan. Independently built clients and the service sign and verify the same form of each message.

## Signatures

- A signature covers a text that names the kind of the message and then the exact encoded bytes, as the signature of a record covers its record. Thus a signature of a request, of job details, of a deletion plan or of a record never passes as the signature of another kind.
- The details of a job and the deletion plan use the field encoding and the bounds of [ArchiveFormat](../archive/ArchiveFormat.md#archive-format).

## Request

- A device signs the method, the path with its query, the digest of the body, its own device identifier, the time of the request and a nonce.
- The service accepts a signature only when its time is close to the arrival of the request. It remembers each nonce of a device until that window ends and refuses a nonce that the device used before. Thus a captured request cannot act again, for another request, another device or another time.

## Job Details

- The part that the service reads names the vault, the job key and the creating device, so the service verifies the signature and this binding without the spec.
- The spec is encrypted for the scope access key. It names the source version and the manifest digest of that version, the recipe with its version, and the output roles.
- An executor refuses an opened spec when it does not derive the job key of its details.
- The job key comes from the source version, the recipe identifier and the output roles of the spec. The recipe version is not part of the key.
