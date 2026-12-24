# File Version

## Description

One immutable content state of a file, described by a signed version manifest. Every change of content makes a new version; nothing changes a version in place.

## Fields

```
versionId: Random opaque identifier, used once in the vault.
nodeId: The file that it belongs to.
manifest: The [VersionManifest](../archive/VersionManifest.md#version-manifest) that reconstructs it.
size: The original size in bytes. Encrypted in the manifest; the service sees only ciphertext lengths.
createdAt: The revision that committed it and the signing device.
```

## Lifecycle

```
staged: Ciphertext uploaded under a pending session. Never visible in the tree.
committed: A committed catalog revision names it. It is current or retained.
retained: No longer current, kept by retention.
purged: A signed deletion plan removed its objects. The history still names it as purged.
```

## Rules

- A version restore is a new catalog revision that makes an earlier version current again. It copies no data, makes no new version and never moves the head back. The version keeps the revision and the device that first committed it.
- Adding a version to a file makes it the current version and keeps the earlier current version retained. A purge of the current version leaves the file without a current version.
- An empty file is a version with zero segments, size zero and the digest of empty input.
- A staged version that no committed revision names never becomes a restore point.
