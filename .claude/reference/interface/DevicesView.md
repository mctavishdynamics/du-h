# Devices View

## Description

The enrolled devices and workers of a vault, with their grants and the means to pair, pause or remove them.

## Entry

Opened from the sidebar on an owner device; other devices see their own grant only.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- Each device with its label, kind, last seen, scope, capabilities, unlock behaviour and cache size; workers also show what [HeadlessClient](../worker/HeadlessClient.md#headless-client) lists.
- Pending pairing requests with their fingerprint.

## Actions

- Approve or reject a pairing; lock this device, sign out, remove a device with the effects of [Revocation](../keys/Revocation.md#revocation) stated first; pause, drain or revoke a worker.

## States

```
empty: Only this device; the action to add one.
denied: Not an owner device; shows its own grant only.
offline: Cached list; pairing and revocation disabled.
```
