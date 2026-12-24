# Job Protocol

## Description

The operations through which the service brokers opaque processing jobs of [ProcessingJobs](../media/ProcessingJobs.md#processing-jobs) between devices, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions).

## Operations

```
createJob:
  needs: Scope, stable job key, encrypted job details signed by the creating device.
  returns: The job, new or the existing one with that key. One that failed more than an hour ago is open again with the new details.
listOffers:
  needs: Device.
  returns: Jobs in the device's scope that are free or whose lease expired.
claimLease:
  needs: Job and device.
  returns: A lease with an epoch and expiry, or taken.
renewLease:
  needs: Job, lease epoch.
  returns: A new expiry, or lost.
submitResult:
  needs: Job, lease epoch, sidecar objects with receipts and the signed binding.
  returns: Published, or stale when the lease, the recipe, the source version or the device grant no longer allows it.
failJob:
  needs: Job, lease epoch and an encrypted reason.
  returns: Released for another device or marked failed after its attempts. A lease that ran out counts as an attempt, so that a job that ends its worker is not offered for ever.
publishSidecars:
  needs: Sidecars that the uploading client made itself, signed by a device that holds derive, each bound to a stored version.
  returns: The sidecars stored in the derivative area of their version. A repeat stores nothing more.
  errors: quotaExceeded.
getSidecars:
  needs: A source version.
  returns: Its sidecars whose signer still holds derive. A revoked worker's sidecars are never served. They come from any target that has them. The newest of each output role comes first, and one answer holds at most 64 MiB; what does not fit is left out.
  errors: targetUnavailable when a target failed and no other had the bytes, so that a preview is never called missing by mistake.
```

## Rules

- The service sees job identifiers, scope, state and lease holders, never the job kind, recipe or input.
- A finished job whose every sidecar comes from a device that lost derive, such as a revoked worker, is offered again.
