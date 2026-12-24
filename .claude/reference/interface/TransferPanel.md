# Transfer Panel

## Description

The view of every upload and download, with what is moving, what is stalled and exactly why.

## Entry

Opened from the sidebar, or automatically as a compact tray when a transfer starts.

## Rules

- It follows [InteractionModel](../design/InteractionModel.md#interaction-model) for restraint, evidence, keyboard, accessibility and the shared states, and says what each state shows here.

## Shows

- Each job row shows name, direction, state of [TransferStates](../transfer/TransferStates.md#transfer-states) with its reason, a progress bar, confirmed bytes of total, and for a moving job its speed and the estimated time.
- V1 has no batches and no evidence strip in a row. The evidence of a version shows in its file row and in the preview panel. The desktop has no details view of a job, so the row gives the whole reason.
- Jobs in three groups, each only when it has jobs: those that need the owner, those in progress, and those that ended. Only a job that has not ended shows a progress bar, so that the accent marks what moves.
- Global controls: pause all, bandwidth limit.

## Actions

- The actions that the state of each [TransferJob](../transfer/TransferJob.md#transfer-job) allows, and change priority with two buttons, which the keyboard reaches.
- A browser says that uploads run only while the tab is open, and that the desktop is the dependable way for a large one.

## States

```
empty: No transfers, with the hint to drop files anywhere.
offline: Jobs show waiting for network.
locked: Jobs that need keys show locked.
failed: The daemon is unreachable; the desktop GUI says so and offers to start it.
```
