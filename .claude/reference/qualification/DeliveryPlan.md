# Delivery Plan

## Description

The order of implementation after the specification is approved. Each milestone leaves a demonstration, adversarial fixtures, a failure report and repeatable commands.

## Milestones

```
formatAndRecovery: Client-only writer, kit, bootstrap, standalone reader, local store, native and browser fixtures. Exit when both directions read across implementations, paths and versions recover from empty state, damage fails safely, and a production format is chosen before migration.
serviceAndTransfers: Relay, publication, S3 adapter, daemon journal, CLI and pairing. Exit when process death and network failure in both directions converge after lost acknowledgements, changed sources are detected, and no plaintext leaves the client.
independence: Standalone S3 restore, second copy, signed snapshots, dry-run maintenance and the operator-loss drill. Exit when recovery works without database, server, application credentials or any device, and again without the primary bucket, with freshness limits shown.
productExperience: Desktop, web, local search, images, proxies and the optional worker. Exit when upload, browse, search, play, seek, lock, resume and restore work across clients, with the worker absent, slow and revoked.
scaleAndOperations: Qualified direct paths, provider matrix, route benchmarks, the interrupted soak and a migration rehearsal.
usersAndHosting: Sharing, account lifecycle, console, customer-controlled backup and exit. Exit when isolation, recipient verification, access changes and a real customer restore after service termination are validated.
```

## Open Work

- Each item here is specified and not built. Its declaration stands, and nothing may claim that the feature exists.
- Search in fields extracted from content, with its indexing job and shared index fragments, as [LocalSearch](../media/LocalSearch.md#local-search) describes.
- A pause, a drain and a display of the jobs of a worker in [HeadlessClient](../worker/HeadlessClient.md#headless-client).
- The choice of a deployment profile at vault creation, and the confirmation of a weaker guarantee, as [DeploymentProfiles.rules](../deployment/DeploymentProfiles.md#rules) requires.
- The metrics that [Observability.metrics](../operations/Observability.md#metrics) names.
- The count of bytes and objects of each target, with its alert and its change of routing, as [Placement.rules](../storage/Placement.md#rules) describes.
- The placement policy of a folder, which a client sets and new versions follow, as [Placement.rules](../storage/Placement.md#rules) requires.
- The option to lock the vault with the screen lock, as [LockAndUnlock.nativeDevice](../keys/LockAndUnlock.md#native-device) describes.
- The evidence strip in the rows of [TransferPanel](../interface/TransferPanel.md#transfer-panel). The row of the file shows it.
- The recovery drill that an owner starts from settings, as [RecoveryDrill.ownerDrill](./RecoveryDrill.md#owner-drill) requires.

## Rules

- The first milestone is format and recovery.
- No managed recovery guarantee is marketed before the last milestone passes.
