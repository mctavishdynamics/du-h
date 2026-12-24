# Processing Jobs

## Description

How derivative, index and verification work is created, leased, executed and published by any authorized device, and how stale or unauthorized results are refused.

## Executors

```
imagePreviews: The uploading client; otherwise a placeholder shows and the job waits for the next authorized endpoint.
videoDerivatives: A desktop or headless client; meanwhile original playback where supported, with an honest pending status.
searchIndex: A local endpoint; meanwhile search uses cached metadata and shows its coverage.
fullVerification: An authorized desktop or headless verifier; meanwhile storage receipts show separately from a full verification.
ciphertextCopies: The service with scoped storage access, retrying by replica and keeping protected data pinned.
snapshotCompaction: An owner device with full scope; meanwhile signed deltas remain for replay.
```

## Rules

- After a version is committed, the uploading client creates a job for each derivative and index fragment that it could not make itself, so the work survives the uploading client closing.
- A job has a stable key built from the input version, the recipe and the output role, never from a plaintext hash. Creating it twice gives one job.
- A job that failed can be asked for again after an hour, so that a full disk or a decoder that was repaired since does not cost the preview for ever.
- Stored derivatives count in the quota of the vault.
- Job details are encrypted and signed by the creating device. An executor decrypts them, checks that the signer was authorized, that the input version is committed or pending as stated, and that the job is in its own scope, before it takes the lease.
- Executors download only the encrypted ranges they need and decode under [DecoderIsolation](./DecoderIsolation.md#decoder-isolation).
- The service offers waiting jobs in pages, and finished jobs never take the place of waiting ones, so every executor reaches every job that it may do.
- Leases are renewed during work; an expired lease can be claimed by another device.
- Each output is a [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) signed by a device holding derive under [Grants](../keys/Grants.md#grants), bound to its source version and recipe version.
- A result is refused when its lease epoch is stale, its recipe is older than the current one, its source version was superseded, or its device was revoked before submission. The first valid result for a job key wins; a duplicate valid result is discarded.
- A result in pieces names them. The service deletes the pieces of the same version that the winning result does not name, which are left over from work that stopped.
- When an owner device purges a version, its derivatives and their jobs are deleted too.
- Clients verify the binding of every derivative before they show it, so a result that the service accepted wrongly still never displays.
- The service can suppress work but cannot make a client run anything outside its recipes.
