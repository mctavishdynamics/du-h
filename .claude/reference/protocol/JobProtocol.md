# Job Protocol

## Description

The operations through which the service brokers opaque processing jobs of [ProcessingJobs](../media/ProcessingJobs.md#processing-jobs) between devices, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions).

## Operations

```
createJob:
  needs: Scope, stable job key, encrypted job details signed by the creating device.
  returns: The job, new or the existing one with that key.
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
  returns: Released for another device or marked failed after its attempts.
```

## Rules

- The service sees job identifiers, scope, state and lease holders, never the job kind, recipe or input.
