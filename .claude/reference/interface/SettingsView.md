# Settings View

## Description

Settings of a device and a vault: recovery, unlock, transfers, caches, independent access and freshness witnesses.

## Entry

Opened from the sidebar.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Sections

```
vault: The name of the vault, for an owner device.
recovery: Kit status, epochs and coverage of [RecoveryKeyRotation](../keys/RecoveryKeyRotation.md#recovery-key-rotation), export a new kit, test a kit offline, renew the storage locations of a saved kit, last recovery drill. The status of the kit is the standing of the surface. A kit file that has a passphrase asks for it once the file is chosen, and no other file does.
unlock: The policy of [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock). A new passphrase is typed twice, in its own dialog.
transfers: Bandwidth limit, worker count within bounds.
caches: Size and budget of derivative caches, clear.
independentAccess: The read path and checks of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles).
witnesses: Pinned witness keys and the threshold of [FreshnessWitness](../publication/FreshnessWitness.md#freshness-witness).
account: Sign out, and on the desktop use another server, as [KeptVaults](../desktop/KeptVaults.md#kept-vaults) describes.
about: Versions, protocol version, and the review status of the protocol.
```

## Placement

- The sections form one column with a heading each, in the order above. The standing of recovery opens the view for an owner device. Recovery, unlock and transfers come first, because an owner uses them. Caches, independent access and witnesses follow under one heading, Advanced, in the same column, so they add no level.
- Worker count sits below the bandwidth limit as a secondary field.
- A problem in any section, such as a failed access check or a witness disagreement, also shows as a banner at the top of the view with its cause and the action that resolves it.

## Browser

- The settings of a browser have recovery, the name of the vault, this browser and about. This browser holds the unlock passphrase, sign out, and the action that makes the browser forget its keys and caches, as [LockAndUnlock.distinctions](../keys/LockAndUnlock.md#distinctions) states.
- The upload limit of a browser stands in the transfers view, and the count of pinned witness keys in about. A browser has no cache, witness or independent access section and no Advanced heading.

## States

```
locked: Only the about section and unlock.
offline: Local settings editable; vault settings read-only.
```
