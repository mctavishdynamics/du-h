# Evidence Status

## Description

The independent evidence flags of a version. Each has its own setting evidence, clearing events, time and replica; they are never collapsed into one success mark.

## Flags

```
stored:
  setBy: Durable service receipts for every segment and the manifest, each with a verified ciphertext length and digest.
  clearedBy: A storage check that finds an object missing or damaged on every replica, or a purge.
  shows: Receipt time and target.
catalogCommitted:
  setBy: The client read and verified the exported revision that names the version, its names, locations and envelopes.
  clearedBy: A rollback or fork that removes that revision from the verified chain.
  shows: Revision number and time.
independentlyRecoverable:
  setBy: The owner-controlled access path of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles) passed its access check, and a root reachable through it holds every record, object and recovery envelope up to a covered revision at or after the version.
  clearedBy: A failed or expired access check, a missing object, or a covered revision that falls behind the version.
  shows: Latest covered revision, last access check and last recovery drill.
verified:
  setBy: An authorized client read the whole version back from a named replica, authenticated it and matched the whole-file digest that it computed from the source. A finished download of the version counts as such a check.
  clearedBy: Loss of that replica's copy or a failed re-check. A check fails only when what the storage holds is missing or does not match; a check that a lost connection, an ended session or a lock cut short changes nothing.
  shows: Verification time and replica.
backedUp:
  setBy: A second failure domain holds verified copies of every object and a complete usable recovery catalog covering the version.
  clearedBy: A failed check of that copy, or lag that leaves the version uncovered.
  shows: Lag in revisions and time, and last successful check.
previewReady:
  setBy: A derivative of the current recipe exists for the version.
  clearedBy: A recipe change or a revocation that invalidates the derivative.
  shows: Nothing about integrity. A missing preview never affects the other flags.
```

## Completion

- An upload is complete when it is stored, catalog committed and independently recoverable. Verification and backup continue after completion with their own indicators.
- In a deployment profile without an independent path, which the owner accepted explicitly, an upload is complete when it is catalog committed, and it shows as service-dependent.
- Waiting for independent coverage shows as a pending state of the transfer, with the lag.
- Nothing removes a local source file automatically. For irreplaceable originals, the client recommends a verified backup and a recovery drill before the owner removes a source.
