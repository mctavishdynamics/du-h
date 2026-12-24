# Archive Format

## Description

The one portable representation of a vault in storage. It is the normative contract that clients, the service, the recovery reader and a second independent reader share, and it depends on nothing else.

## Records

- [BootstrapRecord](./BootstrapRecord.md#bootstrap-record)
- [DataSegment](./DataSegment.md#data-segment)
- [VersionManifest](./VersionManifest.md#version-manifest)
- [CatalogRevision](./CatalogRevision.md#catalog-revision)
- [Snapshot](./Snapshot.md#snapshot)
- [ReplicaInventory](./ReplicaInventory.md#replica-inventory)
- [KeyEnvelopeRecord](./KeyEnvelopeRecord.md#key-envelope-record)
- [MediaSidecar](./MediaSidecar.md#media-sidecar)
- [HeadCheckpoint](./HeadCheckpoint.md#head-checkpoint)

## Layout

- Each storage root holds a stable discovery prefix with one bootstrap object per vault, a records area, an objects area and a derivatives area keyed by vault and source version. The exact prefix names are part of the published format and freeze with it.
- The bootstrap object of a vault has one stable key, the discovery prefix followed by the vault identifier, so that every root holds it under the same key.
- Every other object key is random and opaque, unique per write attempt, and never derived from names, paths, extensions or plaintext digests.
- Every target that holds objects of a vault is a recovery root of it. It receives the bootstrap, every exported revision and every snapshot, so any one surviving root describes the whole history.
- A server-local store uses the same keys as files below its root directory. An ordinary plaintext folder is only a user export.

## Identifiers

Vault, node, version, scope, object, operation and revision identifiers are opaque, random and stable. Revisions also have a number that increases by one along the history.

## Compatibility

- Every reader reads every format version that ever shipped. A writer writes one production version.
- A new format version is introduced by a signed catalog revision that announces it, and a reader that does not know it says which version it needs.
- No client writes a private variant. Native, browser and independent readers pass the same fixtures.
- The encoding and the exact bytes that each signature covers are published with known-answer fixtures. The published format document states the field bounds, and each reader tests them.

## Sparse Reads

[SparseReads](./SparseReads.md#sparse-reads)

## Qualification

[FormatQualification](./FormatQualification.md#format-qualification)

## Recovery Dependencies

The recovery recipient can decrypt the catalog, snapshots, manifests, version keys and grant history of every scope, so a lost device never leaves names or folders unreadable. Ordinary scope holders get none of the vault-wide recovery capability.
