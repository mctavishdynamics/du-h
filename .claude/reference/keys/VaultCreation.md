# Vault Creation

## Description

How the first client creates a vault locally and proves that it can be recovered before it reports recovery ready.

## Steps

- The owner signs in, chooses the deployment as [DeploymentProfiles.choice](../deployment/DeploymentProfiles.md#choice) describes, and names the first device.
- The client asks the service where its storage targets are. When the service does not say, creation stops with an error and nothing is made, because a kit without locations helps least when it is needed.
- The client generates the vault identifier and the keys of [KeyRoles](./KeyRoles.md#key-roles): the owner signing key, its own device identity, the recovery recipient, the first scope access key and catalog key.
- It signs the [BootstrapRecord](../archive/BootstrapRecord.md#bootstrap-record), which binds the vault identifier, the trust anchor and the first recovery recipient. It signs the first catalog revision, which carries the recovery pin of that recipient, the first owner device grant, the envelopes of the catalog key, the storage root and the creation of the root and the system area. The service writes both to every recovery root.
- It produces the [RecoveryKit](./RecoveryKit.md#recovery-kit) and asks the owner to export it.
- The desktop and its command line offer to protect the kit with a passphrase. Without one they say that whoever has the file can read every file.
- It asks the owner to reopen the exported copy from where it was saved and checks it.
- It uploads a small probe version into a reserved system area of the vault, then runs the code of the [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader) with only the reopened kit, reads through the service, and compares the restored bytes. A browser runs the same reader core built to WebAssembly.
- A desktop that has a read path of its own to a recovery root, as in [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader), then runs the reader in a separate process against each such root, with only the kit and that read access. The process has no keystore, no session and no address of the service.
- Each client says what the test read. Only the independent read is called recovery ready. After a read through the service alone, which is all that a browser can do, it says: "The kit opens this vault. Storage was not read independently yet."
- The read through the service proves that the kit opens the vault and that the reader restores exact bytes. It does not prove that a path to the storage exists without the service.

## States

```
creating: Keys exist only in memory. Closing the client discards the vault.
created: The first revision is accepted. The vault works; recovery is not ready. Until the kit is tested, the device keeps it sealed with its own keys, so that a closed window or page never leaves a vault that can have no kit. The next unlock leads back to saving it. A kept kit that is damaged or lost counts as none. It never keeps the owner out of the vault; the status shows that recovery is not ready, and the owner needs a saved copy or a recovery key rotation. Until that test the command `export-kit` writes the kit of a desktop again to a new file, with its passphrase when it had one.
kitExported: The owner exported a kit; it has not been reopened.
recoveryReady: The reopened kit passed the challenge and the reader round trip. The device keeps whether the storage was read independently.
```

## Errors

- When the bootstrap cannot be written to a recovery root, the vault stays created and the client shows which root failed and retries on request. It never reports recovery ready.
- When a root that the desktop reads by itself does not restore the probe, the test fails and names that root, although the kit opens the vault through the service.
- When the reader round trip fails, the client shows the reader's error, keeps the vault, and keeps the persistent recovery marker.

## Rules

- A browser can create a vault, but the client recommends the desktop for creation because the kit export and the reader test are more dependable there.
- The first revision creates the root and, inside the root, the reserved system area, a folder named `.drive-system`. That folder and every node inside it carry the system mark, by which a file list hides the area and another device finds it.
- The probe version is hidden from file lists, counts in no quota shown to the owner, and is kept for later recovery drills.
