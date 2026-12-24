# Devices View

## Description

The enrolled devices and workers of a vault, with their grants and the means to pair, pause or remove them.

## Entry

Opened from the sidebar on an owner device; other devices see their own grant only.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- Each device with its label, its capabilities, the time it was last seen and whether its grant is current or removed. A worker shows the same.
- Pending pairing requests, each with the platform of the new device, the capabilities that it asks for and the time at which it ends. The view never shows a fingerprint, as [DevicePairing](../keys/DevicePairing.md#device-pairing) requires.
- A grant that the owner removed stays in the list, marked as removed.
- Each device shows whether it is the device of this client.

## Actions

- Approve or reject a pairing; lock this device, sign out, and remove a device or a worker with the effects of [Revocation](../keys/Revocation.md#revocation) stated first.
- Approving asks for the code that the new device shows and for a name of the new device. It grants the capabilities that the request asks for.

## States

```
empty: Only this device; the action to add one.
denied: Not an owner device; shows its own grant only.
offline: The list, or the error of reading it; pairing and removal need the service.
```
