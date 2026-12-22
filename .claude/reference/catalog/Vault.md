# Vault

## Description

One encrypted namespace with its own owner trust anchor, keys, history and recovery kit. An account can hold several vaults, each independent.

## Fields

```
vaultId: Random opaque identifier, stable for the life of the vault.
trustAnchor: The owner signing public key at creation.
rootNode: The root folder node.
scopes: The vault scope and any folder scopes, each with its access epoch.
storageRoots: The recovery roots and targets named in signed records.
recoveryEpochs: The pinned recovery recipients in order.
head: The latest committed catalog revision.
```

## Rules

- The vault identifier and trust anchor never change. A successor owner signing key extends the chain from the anchor.
- In v1 a vault has one owner. Its keys follow [KeyRoles](../keys/KeyRoles.md#key-roles).
- A vault is never merged with another. Recovered content enters a new vault by import.
