# Owner Console

## Description

The web console for running the service: accounts, storage, workers, coverage, maintenance and redacted diagnostics, without any way to browse a library. A deployment of one owner has no console: an owner device sees what that owner needs of it on the page Storage and copies of the web app.

## Entry

A signed-in account with the administrator role of [AccessControl.administrators](../trust/AccessControl.md#administrators) opens it in the web client, also without a vault or a device. It is a page of its own at the address /console, and never opens a key.

## Rules

- Every operation of the console looks the role up in the service. A page that is hidden protects nothing.
- Vaults and devices are named by their identifiers alone. The reason text of a deletion plan is not shown, because a person wrote it.
- A change asks for a confirmation that says what it does to the account. A closure names what is lost first.
- An answer is never cached.
- The console never shows a name, path, preview or plaintext digest, because the service has none.

## Phase

managed-hosting

## Sections

```
accounts: Each account with an opaque identifier, its subject at the identity provider, its state, its count of vaults, its used bytes and its quota, and the open invitations. From here an administrator invites, withdraws an invitation, sets a quota, suspends, lifts a suspension, closes and takes a closure back, as [AccountLifecycle](../trust/AccountLifecycle.md#account-lifecycle) describes.
storage: [StorageTargets](../storage/StorageTargets.md#storage-targets) with health, capacity, capability report and credential state, and [Placement](../storage/Placement.md#placement) rules.
backups: The replicas, the storages of customers of [CustomerStorage](../storage/CustomerStorage.md#customer-storage) by the identifier of the account, and the backup of the database, with coverage, lag, the bytes outstanding and whether each answers. The bucket, the endpoint and the credentials of a customer are not shown.
workers: Job queues and lease states by opaque identifier.
recovery: Pending export and independent coverage per vault, by revision.
maintenance: Deletion plan dry runs, executions and halts of [GarbageCollection](../storage/GarbageCollection.md#garbage-collection).
diagnostics: Metrics and failed transfers by opaque identifier, as [Observability](../operations/Observability.md#observability) allows.
audit: What administrators and accounts changed, the newest first, by the identifiers of the accounts.
```

## States

```
denied: The account lacks the administrator role, or lost it since. Each section says so for itself and shows nothing that it had before.
failed: A section whose data failed to load says so; others stay usable.
empty: A section with nothing in it says so.
```
