# Settings View

## Description

Settings of a device and a vault: recovery, unlock, transfers, cached previews and independent access.

## Entry

Opened from the bar at the foot. A list at its left leads to settings, devices, storage and copies, on a shared folder its people, and help. On a narrow window the list is a row above the page.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Sections

```
vault: The name of the vault, for an owner device. While the vault has one owner device, that fact stands here too, with the way to a second. On the desktop also the [VersionLimit](../storage/VersionLimit.md#version-limit): a dialog asks for the rule, then shows what would go with its count, its size and its names, and sets and confirms it with one button. A look alone changes nothing.
recovery: Kit status, epochs and coverage of [RecoveryKeyRotation](../keys/RecoveryKeyRotation.md#recovery-key-rotation), export a new kit, test a kit offline, renew the storage locations of a saved kit, and on the desktop the drill of [RecoveryDrill.ownerDrill](../qualification/RecoveryDrill.md#owner-drill) with its last result. The status of the kit is the standing of the surface. A kit file that has a passphrase asks for it once the file is chosen, and no other file does. A kit that was lost or seen by somebody is replaced in steps that each say what comes next: the new file is saved, opened again from there, and then covers the history, with the count of keys that are left. The owner can give it up until the saved file was opened. When another owner device replaced the key meanwhile, the view says which file to delete and forgets it.
unlock: The policy of [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock), on the desktop with the screen lock. A new passphrase is typed twice, after the present one, in its own dialog.
transfers: Bandwidth limit, worker count within bounds. The present limits are one line, and a button opens their fields.
localFiles: Only on the desktop: the folder of the [VaultMount](../desktop/VaultMount.md#vault-mount), with a button that chooses an empty folder, or that opens and ends the present one, the reason when it is not there, and how many files that were saved in it are not in the vault yet. Below it each [FolderSync](../desktop/FolderSync.md#folder-sync) with its state and the ways to pause, end and rejoin it, a dialog that adds one, and its question about deletions with both answers.
caches: One button that clears the cached previews, with their size.
independentAccess: The read path and checks of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles).
deployment: On an owner device, the chosen profile, its guarantee, and whether recovery depends on the service, as [DeploymentProfiles.choice](../deployment/DeploymentProfiles.md#choice) describes. The browser shows it with the storage and its copies.
decision: Another device warns about the history: an owner device takes the end that the other device verified and decides which end the vault keeps. On the desktop it stands below the sections of every day, with the page that restores another vault from its kit, which every device finds there as in the first launch.
account: Sign out, and on the desktop use another server, as [KeptVaults](../desktop/KeptVaults.md#kept-vaults) describes. The data export of [AccountLifecycle.dataExport](../trust/AccountLifecycle.md#data-export). On a service with several accounts also the state of the account, its [CustomerStorage](../storage/CustomerStorage.md#customer-storage) with the last covered revision and the bytes outstanding, and the closure, whose dialog names each loss first.
removeDevice: Deletes the keys of this device after the owner typed its name. The only owner device of a vault whose recovery kit is not tested is not removed; the dialog leads to the kit instead.
about: Versions, protocol version, and the review status of the protocol. On the desktop also the list of keys. Identifiers and addresses can be copied. The freshness of [FreshnessWitness](../publication/FreshnessWitness.md#freshness-witness) only when a witness is pinned.
oldVault: The desktop page for an old vault, from here, from the first launch and from the locked page. It asks for the kit and one or more copies of the storage, and first only looks. It then says what is there, how fresh it is and what the reader found out, and lets the person choose an end when the history splits. From there it leads to a [RecoveredRestore](../recovery/RecoveredRestore.md#recovered-restore) into a folder, with the free space before it begins, or to a [RecoveredImport](../recovery/RecoveredImport.md#recovered-import) into a new vault. It shows the progress with a pause, and at the end the outcome in the words of the reader with each file that was not restored, also when others were. Versions that are missing and were the current ones come first. What ended shows again when the page opens, until another kit is used. The page can be closed meanwhile, and a bar over the new vault says how far the import is.
```

## Placement

- The sections form one column with a heading each, in the order above. The standing of recovery opens the view for an owner device. Recovery, unlock and transfers come first, because an owner uses them.
- Worker count sits below the bandwidth limit as a secondary field.
- A problem in any section, such as a failed access check, also shows as a banner at the top of the view with its cause and the action that resolves it.

## Storage Page

Storage and copies is a page of its own in the web app. It shows the used, the held and the free space of the quota of the vault, with the copies of the vault, the free space of each storage target where it is known, the plans of the cleanup, and the cleanup itself. An owner device sets the [VersionLimit](../storage/VersionLimit.md#version-limit) there: a choice of all, the last N or N days, then the list of what would go with its size and a button that confirms it. A rule that waits for that is named at the top of the page. One quiet line says whether the database of the service is backed up and that losing it loses no file. From 80 percent on, every page says how much of the space is used.

## States

```
locked: Only the about section and unlock.
offline: Local settings editable; vault settings read-only.
```
