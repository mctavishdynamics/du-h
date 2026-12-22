# Transfer Job

## Description

One logical upload or download that the daemon owns from queue to completion, whatever route, process or network it crosses.

## Fields

```
operationId: Random, created once before the first request and sent with every request of the job.
direction: Upload or download.
source: For an upload, the local path and its identity; for a download, the pinned version.
destination: For an upload, the target folder and its precondition; for a download, the local folder and collision policy.
priority: Interactive or bulk, and a position within the queue.
batch: The batch it belongs to, for fair scheduling and batch choices.
state: One of [TransferStates](./TransferStates.md#transfer-states).
```

## Transitions

- queued to preparing when a slot frees.
- preparing to transferring, blocked or failed.
- transferring to publishing when every segment is confirmed.
- transferring, preparing or publishing to waitingForNetwork, locked, paused or blocked when that condition arises, and back through reconciling when it clears.
- Any non-terminal state to reconciling after a restart of the daemon, except paused, locked and blocked, which keep their state.
- publishing to complete when the completion evidence of [EvidenceStatus](../evidence/EvidenceStatus.md#evidence-status) is present.
- Any state before the signature to canceled on cancel.
- Any state to failed when a failure is permanent.

## Progress

- Progress counts confirmed original bytes: plaintext bytes whose ciphertext has a durable receipt, or for a download, verified bytes synced to disk.
- Retry traffic and finalization show separately, never as progress.
- Speed and estimated time use goodput, verified original bytes per elapsed second including stalls.

## Rules

- Only the daemon changes a state, after its journal records the change. A closed window, a crash of the interface or an exit of any process never makes a job complete.
- A suspended machine resumes its jobs after waking, through reconciling. A reboot does the same when the daemon starts.
