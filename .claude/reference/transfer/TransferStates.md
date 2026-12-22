# Transfer States

## Description

The states that a person sees for an upload or a download, each with its reason, the actions it allows, what happens on restart and what its progress means.

## States

```
queued:
  reason: Waiting for a worker slot in its queue.
  actions: Pause, cancel, change priority.
  onRestart: Stays queued.
  progress: None yet.
preparing:
  reason: Preflight, source fingerprint, destination reservation and session creation or resumption.
  actions: Pause, cancel.
  onRestart: Prepares again; a repeated session start returns the same session.
  progress: Entries checked and bytes to transfer.
transferring:
  reason: Segments are moving.
  actions: Pause, cancel, change priority, set a bandwidth limit.
  onRestart: Reconciling.
  progress: Confirmed original bytes, speed and estimated time.
waitingForNetwork:
  reason: No connection, or the service or target is unreachable.
  actions: Pause, cancel.
  onRestart: Reconciling, then transferring when the network returns.
  progress: Unchanged confirmed bytes and the time of the last attempt.
locked:
  reason: The work needs keys or plaintext and the device is locked.
  actions: Unlock, cancel.
  onRestart: Stays locked until unlock.
  progress: Unchanged.
paused:
  reason: The user paused it or all transfers. Shows the grace expiry date.
  actions: Resume, cancel.
  onRestart: Stays paused.
  progress: Unchanged.
blocked:
  reason: A condition that needs a person, named exactly, such as a full disk, a denied permission, a changed source, an exceeded quota, a name collision, expired target credentials or a refused grant.
  actions: The resolution that fits the reason, such as choose another disk, restart as a new version or retry, and cancel.
  onRestart: Stays blocked until the condition clears.
  progress: Unchanged.
reconciling:
  reason: Comparing the journal with the service receipts and checking the source or the partial file after a restart or an uncertain result.
  actions: Pause.
  onRestart: Reconciles again.
  progress: Segments checked.
publishing:
  reason: For an upload, finalizing, signing, Saving recovery record or waiting for independent coverage. For a download, verifying the whole file and moving it into place.
  actions: Cancel only before the signature was sent.
  onRestart: Reconciles the outcome of the commit before anything else.
  progress: The publication step and, while waiting for coverage, the lag.
complete:
  reason: The evidence that completion requires is present.
  actions: Open, show in folder, verify now.
  onRestart: Stays complete.
  progress: Final verified size and the evidence flags.
canceled:
  reason: The user canceled before the signature. Nothing was published and no existing file changed.
  actions: Remove from the list, start again.
  onRestart: Stays canceled.
  progress: None.
failed:
  reason: A failure that retrying cannot fix, such as integrity failure on every replica or an expired session, with its details.
  actions: Start again as a new transfer, show details.
  onRestart: Stays failed.
  progress: What was confirmed before the failure.
```
