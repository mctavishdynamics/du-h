# Transfer Daemon

## Description

The per-user Rust background process that owns keys, transfers, the journal and the local catalog cache, independent of any window.

## Owns

- The [TransferJournal](../transfer/TransferJournal.md#transfer-journal) and every job of [UploadContract](../transfer/UploadContract.md#upload-contract) and [DownloadContract](../transfer/DownloadContract.md#download-contract), scheduled by [TransferScheduling](../transfer/TransferScheduling.md#transfer-scheduling).
- The device keys under [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock).
- The independent access checks of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles).
- Local derivative work and the search index.
- The vaults set aside by [KeptVaults](./KeptVaults.md#kept-vaults).
- The [VaultMount](./VaultMount.md#vault-mount) and its staging files.
- Each [FolderSync](./FolderSync.md#folder-sync) and its last agreed state.

## Interface

[DaemonIpc](../protocol/DaemonIpc.md#daemon-ipc)

## Rules

- It starts with the user session through the user service manager and keeps running when the GUI closes.
- It resumes every job after a crash, a suspend or a reboot through reconciliation. A machine that slept goes on with the next attempt of each job.
- It runs with the user's privileges only.
