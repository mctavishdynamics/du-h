# Delivery Plan

## Description

The order of implementation after the specification is approved. Each milestone leaves a demonstration, adversarial fixtures, a failure report and repeatable commands.

## Milestones

```
formatAndRecovery: The client-only writer [LocalWriter](../client/LocalWriter.md#local-writer) and its store [LocalStore](../client/LocalStore.md#local-store), the kit, the bootstrap, the standalone reader, native and browser fixtures. Exit when both directions read across implementations, paths and versions recover from empty state, damage fails safely, and a production format is chosen before migration.
serviceAndTransfers: Relay, publication, S3 adapter, daemon journal, CLI and pairing. Exit when process death and network failure in both directions converge after lost acknowledgements, changed sources are detected, and no plaintext leaves the client.
independence: Standalone S3 restore, second copy, signed snapshots, dry-run maintenance and the operator-loss drill. Exit when recovery works without database, server, application credentials or any device, and again without the primary bucket, with freshness limits shown.
productExperience: Desktop, web, local search, images, proxies and the optional worker. Exit when upload, browse, search, play, seek, lock, resume and restore work across clients, with the worker absent, slow and revoked.
scaleAndOperations: Qualified direct paths, provider matrix, route benchmarks, the interrupted soak and a migration rehearsal.
usersAndHosting: Sharing, account lifecycle, console, customer-controlled backup and exit. Exit when isolation, recipient verification, access changes and a real customer restore after service termination are validated.
```

## Open Work

- Each item here is specified and not built. Its declaration stands, and nothing may claim that the feature exists.
- At an unresolved fork a client lists the branches and an owner device signs the continuation, as [HistoryContinuation.fork](../publication/HistoryContinuation.md#fork) requires. Today every client stops at the fork with a security warning.
- Search in fields extracted from content, with its indexing job and shared index fragments, as [LocalSearch](../media/LocalSearch.md#local-search) describes.
- The trash shows whether an independent backup still holds an item, as [TrashView.shows](../interface/TrashView.md#shows) and [Trash](../catalog/Trash.md#trash) require, on the desktop and in the browser.
- More than one owner device for a vault, with the owner signing secret wrapped to each one, as [KeyRoles.roles](../keys/KeyRoles.md#roles) describes, and the choice of scope and capabilities when a pairing is approved. Until then the device that created the vault is its only owner device.
- The rotation of the recovery key, which writes a [KeyEnvelopeRecord](../archive/KeyEnvelopeRecord.md#key-envelope-record) for each catalog key and gives a new kit, as [RecoveryKit](../keys/RecoveryKit.md#recovery-kit) describes. Readers open such records; no client writes one. At an unresolved fork a reader checks a kit against the first recovery recipient only, so a rotated kit would be called the wrong key there.
- A pause, a drain and a display of the jobs of a worker in [HeadlessClient](../worker/HeadlessClient.md#headless-client).
- The choice of a deployment profile and of the recovery roots at vault creation, and the confirmation of a weaker guarantee, as [DeploymentProfiles.rules](../deployment/DeploymentProfiles.md#rules) and [VaultCreation.steps](../keys/VaultCreation.md#steps) require.
- The direct route to storage with its grants, as [TransferRoutes.directGrants](../transfer/TransferRoutes.md#direct-grants) describes.
- The metrics that [Observability.metrics](../operations/Observability.md#metrics) names.
- The count of bytes and objects of each target, with its alert and its change of routing, as [Placement.thresholds](../storage/Placement.md#thresholds) and [Placement.rules](../storage/Placement.md#rules) describe.
- The placement policy of a folder, which a client sets and new versions follow, as [Placement.rules](../storage/Placement.md#rules) and [CatalogMutation.operations](../catalog/CatalogMutation.md#operations) require, and the challenge [RenamedMovedUpdatedTrashedFileRestoresWithoutTheService](../tests/ChallengeScenarios.md#renamed-moved-updated-trashed-file-restores-without-the-service) with its move to another storage target.
- The option to lock the vault with the screen lock, as [LockAndUnlock.nativeDevice](../keys/LockAndUnlock.md#native-device) describes.
- In the setup of the desktop, the certificate status and protocol version of the service, the suggestion to create or to join, the read path with its first check, and the lock policy, as [FirstLaunch.steps](../interface/FirstLaunch.md#steps) requires.
- In the desktop window, the mark and the time of cached content, the name of a missing grant and the device that can give it, and the details of a security warning, as [InteractionModel.surfaceStates](../design/InteractionModel.md#surface-states) and [InteractionModel.securityWarnings](../design/InteractionModel.md#security-warnings) require.
- In the desktop window, waiting for a change that is being saved before the window closes, errors beside the control that caused them, and rare settings behind a button, as [InteractionModel.changes](../design/InteractionModel.md#changes) and [InteractionModel.actionWeight](../design/InteractionModel.md#action-weight) require.
- In the desktop window, the evidence strip of each version and the download of one version, as [VersionHistory](../interface/VersionHistory.md#version-history) requires.
- In the settings of the desktop, the caches, the witnesses, the independent access, the lock policy and a new passphrase, and the sections that a locked device shows, as [SettingsView](../interface/SettingsView.md#settings-view) requires.
- In the desktop window, the sizes, times and evidence of both items in the collision dialog, and a new question when the destination changed while it was open, as [CollisionDialog](../interface/CollisionDialog.md#collision-dialog) requires.
- On the desktop, the status icon and the text scale of the system, as [DesktopApp.linux](../desktop/DesktopApp.md#linux) requires.
- The recovery drill that an owner starts from settings, as [RecoveryDrill.ownerDrill](./RecoveryDrill.md#owner-drill) requires.

## Rules

- The first milestone is format and recovery.
- No managed recovery guarantee is marketed before the last milestone passes.
