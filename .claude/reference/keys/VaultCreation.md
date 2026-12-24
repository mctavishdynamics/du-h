# Vault Creation

## Description

How the first client creates a vault locally and proves that it can be recovered before it reports recovery ready.

## Steps

- The owner signs in, chooses the deployment and the storage targets that hold recovery roots, and names the first device.
- The client generates the vault identifier and the keys of [KeyRoles](./KeyRoles.md#key-roles): the owner signing key, its own device identity, the recovery recipient, the first scope access key and catalog key.
- It signs the [BootstrapRecord](../archive/BootstrapRecord.md#bootstrap-record), which binds the vault identifier, the trust anchor and the first recovery recipient. It signs the first catalog revision, which carries the recovery pin of that recipient, the first owner device grant, the envelopes of the catalog key, the storage root and the creation of the root and the system area. The service writes both to every recovery root.
- It produces the [RecoveryKit](./RecoveryKit.md#recovery-kit) and asks the owner to export it.
- It asks the owner to reopen the exported copy from where it was saved and checks it.
- It uploads a small probe version into a reserved system area of the vault, then runs the code of the [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader) with only the reopened kit against the storage that holds the vault, and compares the restored bytes. Each client runs that code in its own process; a browser runs it built to WebAssembly.
- In a vault behind a service, the round trip reads through the service. It proves that the kit opens the vault and that the reader restores exact bytes. It does not prove that a path to the storage exists without the service. The check of the read path of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles) proves that.
- Only then does it mark recovery ready.

## States

```
creating: Keys exist only in memory. Closing the client discards the vault.
created: The first revision is accepted. The vault works; recovery is not ready. Until the kit is tested, the device keeps it sealed with its own keys, so that a closed window or page never leaves a vault that can have no kit. The next unlock leads back to saving it. A kept kit that is damaged or lost counts as none. It never keeps the owner out of the vault; the status shows that recovery is not ready, and the owner needs a saved copy or a recovery key rotation.
kitExported: The owner exported a kit; it has not been reopened.
recoveryReady: The reopened kit passed the challenge and the reader round trip.
```

## Errors

- When the bootstrap cannot be written to a recovery root, the vault stays created and the client shows which root failed and retries on request. It never reports recovery ready.
- When the reader round trip fails, the client shows the reader's error, keeps the vault, and keeps the persistent recovery marker.

## Rules

- A browser can create a vault, but the client recommends the desktop for creation because the kit export and the reader test are more dependable there.
- The first revision creates the root and, inside the root, the reserved system area, a folder named `.drive-system`. That folder and every node inside it carry the system mark, by which a file list hides the area and another device finds it.
- The probe version is hidden from file lists, counts in no quota shown to the owner, and is kept for later recovery drills.
