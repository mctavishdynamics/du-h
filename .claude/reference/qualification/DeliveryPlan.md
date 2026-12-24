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
- The desktop client and the daemon on macOS and Windows, as [DesktopPlatforms](../desktop/DesktopPlatforms.md#desktop-platforms) describes, with the screen lock of [LockAndUnlock.nativeDevice](../keys/LockAndUnlock.md#native-device) there. The code is written. On Windows it ran only in wine, which has no app container and no screen lock, and on macOS it was only compiled. Until it ran on the real systems nothing may claim that they are supported.
- Synchronized folders on macOS, which are built and off until they ran on a real Mac, and the vault as a folder on macOS and Windows.

## Rules

- The first milestone is format and recovery.
- No managed recovery guarantee is marketed before the last milestone passes.
