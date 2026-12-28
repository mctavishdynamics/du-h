# Observable Metadata

## Description

The complete list of fields that the service, its database and the storage targets can see, each with its purpose. Anything not listed stays encrypted on the endpoints.

## Rules

- A new field that the service or storage can see needs an entry here with its purpose before it ships.
- No product text, release note or interface claims zero knowledge or concealment of traffic patterns. The product says that the operator cannot read names or content, and that it can see what this list names.
- The service never logs a parent path, a name or any plaintext relation between nodes.

## Visible To Service

```
accounts: Account identifier, identity-provider subject and contact address, for sign-in, quotas and notices. On a deployment with several accounts also the state of each, its quota, the digest and the lifetime of its invitation, and who changed it when, for the lifecycle of the account.
customerStorage: Endpoint, region, bucket, folder and credentials of the storage that an account names for its own copy, for writing that copy. The credentials are sealed in the database, and no answer shows them.
devices: Device identifier, public keys, platform, the capabilities that a pairing request asks for, last-seen time and network address, for authentication and pairing. The device label is encrypted.
opaqueIdentifiers: Vault, node, version, scope, object, session, operation and job identifiers, for coordination, receipts and preconditions.
grantMembership: Which device holds a grant on which opaque scope, its capabilities, its epoch and its expiry, for authorization.
sharing: Which vaults are shared, which accounts are members with which role, which devices belong to each, the digest and the lifetime of an invitation, and the times of these, for the second line of the access checks. The names of the people are sealed.
keyEnvelopes: Opaque envelopes with the scope access keys for each grant, with the grant identifier and the access epoch, for delivery to its device. The service cannot open one. Their number shows how often the access epoch rotated.
bootstrap: The bootstrap record of each vault, with the public trust anchor and the public key of the recovery recipient, for creation, pairing and copies to every root.
sizesAndCounts: Ciphertext lengths, segment counts, object counts and encrypted page sizes, for quotas, receipts and placement. They reveal approximate file sizes.
ciphertextDigests: Digests of ciphertext, for receipts and integrity checks of stored bytes.
revisions: Revision numbers, predecessor digests, signer device identifiers and commit times, for publication.
storageLocators: Target and object key of each object, for reads and replication.
activity: Times, network addresses and request patterns, for operation and abuse control.
jobs: Job identifier, scope, lease holder, state and the sizes of outputs. The kind of job and its recipe are encrypted, but the existence of a playback proxy reveals that a version is a video.
derivatives: The output role of each published derivative, its source version, its signer device and its size, for delivery of the one that a client asks for. The role reveals whether a file is a picture or a video.
remoteDownloads: That a device asked for a download by the server, its state, its reason when it failed, the bytes that came, and the geometry of its files, for the relay and the quota. For a ZIP file of the vault also which version it is. The fetcher, a program apart from the service, sees the link and the contents while they pass through it.
coverage: Which revisions each replica and each recovery root covers, for evidence and lag.
deletionPlans: The object keys that a signed deletion plan names, its revision and the short reason text that the owner device wrote in it, for execution and its report.
```

## Visible To Storage

```
objects: Opaque random object keys, ciphertext lengths, write and read times, and the discovery prefix with its record type and format version.
```

## Never Visible

- Names, paths, folder membership, extensions and MIME types.
- Plaintext digests, EXIF and GPS fields, thumbnails, previews, media and search text or queries.
- Unwrapped keys of any kind, the recovery key file and the owner signing secret.
- Device labels and any local file path of a source or a destination.

## Residual Leakage

Sizes, object counts, timing, network addresses, opaque group relationships between scopes and devices, and access patterns stay observable. A derivative reveals the kind of its file. The product does not conceal them.
