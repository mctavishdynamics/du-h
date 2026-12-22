# Owner Console

## Description

The web console for running the service: accounts, storage, workers, coverage, maintenance and redacted diagnostics, without any way to browse a library.

## Entry

A signed-in account with the administrator role opens it in the web client.

## Rules

- Capability warnings show before direct transfers are enabled.
- The console never shows a name, path, preview or plaintext digest, because the service has none.

## Sections

```
accounts: Accounts and quotas.
storage: [StorageTargets](../storage/StorageTargets.md#storage-targets) with health, capacity, capability report and credential state, and [Placement](../storage/Placement.md#placement) rules.
backups: Backup destinations and their coverage and lag.
workers: Job queues and lease states by opaque identifier.
recovery: Pending export and independent coverage per vault, by revision.
maintenance: Deletion plan dry runs, executions and halts of [GarbageCollection](../storage/GarbageCollection.md#garbage-collection).
diagnostics: Metrics and failed transfers by opaque identifier, as [Observability](../operations/Observability.md#observability) allows.
```

## States

```
denied: The account lacks the administrator role.
failed: A section whose data failed to load says so; others stay usable.
```
