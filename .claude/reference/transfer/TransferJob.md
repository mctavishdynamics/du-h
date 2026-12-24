# Transfer Job

## Description

One logical upload or download that the daemon owns from queue to completion, whatever route, process or network it crosses.

## Fields

```
operationId: Random, created once before the first request and sent with every request of the job.
direction: Upload or download.
source: For an upload, the local path and its identity; for a download, the pinned version.
destination: For an upload, the target folder and its precondition; for a download, the local folder. A download never replaces an existing file.
priority: First, normal or last. A new job is normal, and the person can change it.
state: One of [TransferStates](./TransferStates.md#transfer-states).
```

## Transitions

- queued to preparing when a slot frees.
- preparing to transferring, blocked or failed.
- transferring to publishing when every segment is confirmed.
- transferring or preparing to waitingForNetwork, locked, paused or blocked when that condition arises, and publishing to waitingForNetwork, locked or blocked. The next attempt compares the journal with the receipts before it sends anything.
- paused, blocked or waitingForNetwork to reconciling when the person resumes the job.
- Any non-terminal state to reconciling after a restart of the daemon, except queued, paused, locked and blocked, which keep their state.
- publishing to complete when the evidence that [EvidenceStatus.completion](../evidence/EvidenceStatus.md#completion) names is present.
- Any state before the signature to canceled on cancel.
- Any state to failed when a failure is permanent.

## Progress

- Progress counts confirmed original bytes: plaintext bytes whose ciphertext has a durable receipt, or for a download, verified bytes synced to disk.
- Retry traffic and finalization show separately, never as progress.
- Speed is the rate of the bytes that the job moved over the line in the last five seconds, with record overhead, control answers and retries included. The estimated time divides the original bytes that remain by that speed.

## Rules

- Only the daemon changes a state, after its journal records the change. A closed window, a crash of the interface or an exit of any process never makes a job complete.
- A job on a machine that slept goes on after waking with its next attempt, or waits for the network. After a reboot the jobs go on through reconciling when the daemon starts.
