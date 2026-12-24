# Node

## Description

A file or a folder in a vault, with a stable identity that survives renames and moves.

## Fields

```
nodeId: Random opaque identifier, stable for the life of the node.
kind: File or folder.
parent: The node identifier of the parent folder. Encrypted.
name: A name of [NodeNames](../names/NodeNames.md#node-names). Encrypted.
scope: The scope that holds it.
currentVersion: For a file, the current [FileVersion](./FileVersion.md#file-version).
retainedVersions: For a file, earlier versions that retention keeps.
placementPolicy: For a folder, an optional storage target policy of the deferred [Placement](../storage/Placement.md#placement). v1 reads it and never sets it.
trashed: The revision and the original parent when it was moved to trash.
sourceTimes: The modification time of the source, encrypted, for display and restore.
system: True when the node lies in the reserved system area of [VaultCreation](../keys/VaultCreation.md#vault-creation).
```

## Rules

- The tree has one root and no cycle. Every node except the root has exactly one parent.
- Every node except the root lies in a folder that exists and is not purged. A purged node is gone from the tree: no later operation names it, and it never restores.
- Empty folders are nodes and survive upload, restore and recovery.
- Parent, name and folder membership are only in encrypted catalog records. The service sees node identifiers without their relations.
- A move or a rename keeps the node identifier and every version.
