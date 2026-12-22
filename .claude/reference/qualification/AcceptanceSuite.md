# Acceptance Suite

## Description

The acceptance tests R01 to R18 of the running product. They are qualification work after implementation; none has run.

## Scenarios

- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Destroy all test service state and normal device keys.
  requiredResult: The original kit and independent read access restore the complete retained namespace and exact bytes using only the reader.
  status: not run
  owners:
    - [RecoveryKit](../keys/RecoveryKit.md#recovery-kit)
    - [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Add a bucket, rename a folder, rotate normal keys, add then revoke a device and restore an older version.
  requiredResult: The kit from vault creation still works for all retained data, and the reader reconstructs valid historical authorization.
  status: not run
  owners:
    - [RecoveryKit](../keys/RecoveryKit.md#recovery-kit)
    - [Grants](../keys/Grants.md#grants)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Freeze a mirror, continue uploading, then remove the primary.
  requiredResult: Only the covered history restores. The interface had shown lag and never reported the missing revision as independently recoverable.
  status: not run
  owners:
    - [EvidenceStatus](../evidence/EvidenceStatus.md#evidence-status)
    - [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Replay an older head, remove a batch, introduce a fork and tamper with a signed name.
  requiredResult: Invalid history is rejected, ambiguity is surfaced, and a missing witness is distinguished from proof of freshness.
  status: not run
  owners:
    - [HistoryVerification](../publication/HistoryVerification.md#history-verification)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Give storage and application administrators all service secrets and a test database copy.
  requiredResult: Neither has a usable path to originals, thumbnails, names, plaintext digests, indexes or recovery material. Client update risk is audited separately.
  status: not run
  owners:
    - [ObservableMetadata](../trust/ObservableMetadata.md#observable-metadata)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Attempt a forged pairing, an unauthorized scope change and a promotion of a preview worker.
  requiredResult: Clients reject grants without valid owner authorization, and a disabled device obtains no new authorized work.
  status: not run
  owners:
    - [DevicePairing](../keys/DevicePairing.md#device-pairing)
    - [Grants](../keys/Grants.md#grants)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Drop a successful upload response and kill both processes at random checkpoints.
  requiredResult: Only missing work resumes, exactly one version is published, and confirmed ciphertext is reused even after a route change.
  status: not run
  owners:
    - [UploadContract](../transfer/UploadContract.md#upload-contract)
    - [TransferRoutes](../transfer/TransferRoutes.md#transfer-routes)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Kill the publisher between every pair of publication states.
  requiredResult: No partial file appears, and readers and the rebuilt index agree on each committed revision.
  status: not run
  owners:
    - [Publication](../publication/Publication.md#publication)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Interrupt a download before data sync, range sync and rename, including disk exhaustion.
  requiredResult: It resumes from safe ranges, verifies exact bytes, preserves conflicting user files and never shows partial content as final.
  status: not run
  owners:
    - [DownloadContract](../transfer/DownloadContract.md#download-contract)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Modify the source during a transfer, including same-length edits.
  requiredResult: No mixed-generation version is published; a new version or a snapshot is offered and unrelated progress is kept.
  status: not run
  owners:
    - [SourceConsistency](../transfer/SourceConsistency.md#source-consistency)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Corrupt, substitute, truncate or reorder data, including sparse seek windows.
  requiredResult: Authentication stops invalid playback or restore, healthy replicas repair only the damaged part, and failure is visible when none survives.
  status: not run
  owners:
    - [DownloadContract](../transfer/DownloadContract.md#download-contract)
    - [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Force direct and relay fallbacks, expired grants, stale writes and mismatched ciphertext lengths.
  requiredResult: No path sends plaintext to storage or overwrites a published object, and authority renews without losing the session.
  status: not run
  owners:
    - [TransferRoutes](../transfer/TransferRoutes.md#transfer-routes)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Upload an unsupported video in a browser, then start a worker and later revoke it.
  requiredResult: The original completes independently, the pending preview resolves once, stale results never replace newer media, and no server decoder appears.
  status: not run
  owners:
    - [ProcessingJobs](../media/ProcessingJobs.md#processing-jobs)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Open a 5000-photo folder with warm derivatives and seek a large video from both clients.
  requiredResult: The targets of the quality targets are met on a defined warm route.
  status: not run
  owners:
    - [ImagePreviews](../media/ImagePreviews.md#image-previews)
    - [QualityTargets](./QualityTargets.md#quality-targets)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Race a trash recovery, a stale deletion plan, a replica copy and a retained snapshot.
  requiredResult: No referenced object is removed, unknown reference state blocks cleanup, and a restore after the race matches the expected retained set.
  status: not run
  owners:
    - [GarbageCollection](../storage/GarbageCollection.md#garbage-collection)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Restore hostile paths, unsupported versions, case collisions and missing permissions.
  requiredResult: The reader never escapes the output root or silently loses files, and distinct errors and resumable progress survive failure.
  status: not run
  owners:
    - [RestoreWriting](../recovery/RestoreWriting.md#restore-writing)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Install the reader cleanly for a hosted customer after disabling provider login and every service endpoint.
  requiredResult: Customer-controlled access works without the operator; otherwise the service dependency had been declared.
  status: not run
  owners:
    - [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles)
- description: One acceptance test of the running product, with the declarations it proves.
  exercise: Interrupt a 1 TiB round trip under the fault matrix.
  requiredResult: The whole-file digest matches, resources stay bounded, and recovery times, retransmission and throughput are reported. A small synthetic run cannot satisfy it.
  status: not run
  owners:
    - [FaultMatrix](./FaultMatrix.md#fault-matrix)
    - [UploadContract](../transfer/UploadContract.md#upload-contract)

## Rules

- No scenario is reported as passed without a recorded run that names the workload, platform, route, provider and software versions.
- A scenario that cannot run yet stays not run; it is never inferred from a design review or a compiled program.
