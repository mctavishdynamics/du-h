# Storage Copies

## Description

The view of the desktop of where the vault is stored, what the service keeps there and which deletion plans wait. The page of the web app is [SettingsView.storagePage](./SettingsView.md#storage-page).

## Entry

Opened from the used space in the bar at the foot, or from the list beside the settings.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- The standing of the copies in one sentence beside a mark.
- The used, the held and the whole space of the quota.
- Each storage target with its identifier, its role, the revisions behind it, its last error, the time it has been failing, its free space where it is known, and the result of its last check, as objects intact, repaired, or missing with no copy that has them.
- Beside them the [CustomerStorage](../storage/CustomerStorage.md#customer-storage) of the account, with the last revision that it covers and the bytes that are still to be copied, and on a service with several accounts whether the vault depends on the service alone.
- One line on the backup of the database of the service.
- The owner's own read paths of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles), each with the time, the covered revision and the count of objects of its last check, a control that checks them now, and controls that add a read path and remove one.
- The deletion plans of [GarbageCollection](../storage/GarbageCollection.md#garbage-collection) on an owner device, with the count of objects and the bytes of each, its state, the time it runs or the reason it waits, a halt of the vault with its reason, and a control that cancels a plan that is pending or stale.
- On an owner device, the control that starts a cleanup, which first shows what it would delete, and a [VersionLimit](../storage/VersionLimit.md#version-limit) that waits for the owner.

## States

```
empty: The service names no storage target yet; the view says so.
partial: The reason that the plans could not be read shows in words.
offline: The copies and the plans that were read stay visible, and a cleanup is disabled. A check of a read path reads the storage without the service and stays possible.
denied: A device that is not an owner device sees the targets and no deletion plan.
failed: A failed check of a read path shows in the failure colour, with the name of the read path and its problem.
```
