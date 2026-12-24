# Processing Jobs

## Description

How derivative, index and verification work is created, leased, executed and published by any authorized device, and how stale or unauthorized results are refused.

## Executors

```
imagePreviews: The uploading client; otherwise a placeholder shows and the job waits for the next authorized endpoint.
videoDerivatives: A desktop or headless client; meanwhile original playback where supported, with an honest pending status.
searchIndex: Not in v1. A local endpoint, for the content fields of search; meanwhile search uses names and paths.
fullVerification: An authorized desktop or headless verifier; meanwhile storage receipts show separately from a full verification.
ciphertextCopies: The service with scoped storage access, retrying by replica and keeping protected data pinned.
snapshotCompaction: An owner device with full scope; meanwhile signed deltas remain for replay.
```

## Rules

- After a version is committed, the uploading client creates a job for each derivative that it could not make itself, so the work survives the uploading client closing.
- A job has a stable key built from the input version, the recipe and the output role, never from a plaintext hash. Creating it twice gives one job.
- Job details are encrypted and signed by the creating device. An executor decrypts them, checks that the signer was authorized, that its own grant holds read and derive, that the input version is committed or pending as stated, and that the job is in its own scope, before it takes the lease.
- Executors download only the encrypted ranges they need and decode under [DecoderIsolation](./DecoderIsolation.md#decoder-isolation).
- The service offers waiting jobs in pages, and finished jobs never take the place of waiting ones, so every executor reaches every job that it may do.
- Leases are renewed during work; an expired lease can be claimed by another device. An executor stops the work and removes its plaintext when its lease runs out or the device locks.
- A desktop client takes waiting jobs only for the streaming copy of a video that it uploaded. When the owner asks for the copies of a folder, it also takes the waiting work of other devices until none is left. A headless client takes every waiting job that it may do.
- A job that fails is reported to the service with its reason, encrypted to the vault. A job that the transfer meter of the device stopped is not reported as failed.
- Each output is a [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) signed by a device holding derive under [Grants](../keys/Grants.md#grants), bound to its source version and recipe version.
- The service refuses a result when its lease epoch or the state of its job no longer allows it, when its device or the signer of a sidecar does not hold derive, or when it names a source version and manifest digest that are not stored. The service cannot read a recipe. An older version keeps its own derivatives. The first valid result for a job key wins; a duplicate valid result is discarded.
- A result in pieces names them. The service deletes the pieces of the same version that the winning result does not name, which are left over from work that stopped.
- When an owner device purges a version, it has the service delete the derivatives and their jobs at once. When that fails, the next deletion plan does it.
- A client shows a derivative only when its signature verifies, it names the vault, the source version and the manifest digest of that version, its signer holds read and derive over the vault scope at the verified head, and its recipe is one of [DerivativeRecipes](./DerivativeRecipes.md#derivative-recipes) and not older than the current version of that recipe. A derivative from a revoked device is never shown, whenever it was made. Thus a result that the service accepted wrongly still never displays.
- Among the derivatives of a role that pass this check, a client uses the newest, by recipe version and then by creation time.
- The service can suppress work but cannot make a client run anything outside the recipes of [DerivativeRecipes](./DerivativeRecipes.md#derivative-recipes).
