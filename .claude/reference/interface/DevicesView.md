# Devices View

## Description

The enrolled devices and workers of a vault, with their grants and the means to pair or remove them.

## Entry

Opened from the sidebar on an owner device; other devices see their own grant only.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- Each device with its label, kind, last seen, scope, capabilities, unlock behaviour and cache size. A [HeadlessClient](../worker/HeadlessClient.md#headless-client) is one of them and shows what it reports, how old that is, and whether it follows the last order.
- Which device this client is. A device that an owner removed stays in the list, marked as removed.
- Pending pairing requests, each with the platform of the new device, the capabilities that it asks for and the time at which it ends. The fingerprint shows only on the device that asks, and is typed here.
- Each device as full access or limited access, and what limited access allows. The person owns the vault through the account, so no text says that a device owns it. An owner device of [DevicePairing](../keys/DevicePairing.md#device-pairing) is called a device with full access.
- While one device alone has full access, that fact as the standing of the surface, with what the other devices can still do and the way to a second one, and stronger when the one is a browser. The sidebar and the settings say it too, and the files of a browser in one quiet line that can be put away there.
- On an owner device every surface says that a request waits, in the sidebar and in a banner that leads here.

## Actions

- Approving asks for the code that the new device shows and for a name of the new device.
- Approve or reject a pairing; lock this device, sign out, remove a device or worker with the effects of [Revocation](../keys/Revocation.md#revocation) stated first.
- Full access: suggested at the approval of a device that asked for it, with what it allows, and can be turned off there for a device that others use too. A device with limited access asks for it here, shows its code and waits; the approving device names it by its label.
- An owner device sends the keys again to every device, for one that missed some of them and cannot open some files.
- An owner device orders a worker to pause, to drain or to go on, and sets its limits.

## States

```
empty: Only this device; the action to add one.
denied: Not an owner device; shows its own grant only.
offline: Cached list; pairing and revocation disabled.
```
