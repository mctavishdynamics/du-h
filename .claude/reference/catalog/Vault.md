# Vault

## Description

One encrypted namespace with its own owner trust anchor, keys, history and recovery kit. An account can hold several vaults, each independent.

## Fields

```
vaultId: Random opaque identifier, stable for the life of the vault.
trustAnchor: The owner signing public key at creation.
rootNode: The root folder node.
name: What the owner calls the vault, encrypted like every other name. Without one, clients show the start of the vault identifier.
scopes: The vault scope and any folder scopes, each with its access epoch.
storageRoots: The recovery roots and targets named in signed records.
recoveryEpochs: The pinned recovery recipients in order.
head: The latest committed catalog revision.
```

## Rules

- The vault identifier and trust anchor never change. A successor owner signing key extends the chain from the anchor.
- A vault has one owner. Its keys follow [KeyRoles](../keys/KeyRoles.md#key-roles). In the team-sharing phase, a folder that the owner shares is a vault of its own, as [TeamSharing](../sharing/TeamSharing.md#team-sharing) describes.
- The root node has no name of its own, and readers refuse to change it. The name of the vault is the name of a folder with the system flag inside the hidden system folder: the oldest one, when two devices made one at the same time. It uses the existing operations, so every reader that ever shipped accepts it and leaves it out of a restore.
- Only a device that manages the vault names it. The name follows the rules of [NodeNames](../names/NodeNames.md#node-names), and every device shows the same one.
- A vault is never merged with another. Recovered content enters a new vault by import.
