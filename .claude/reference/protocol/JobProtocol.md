# Job Protocol

## Description

The operations through which the service brokers opaque processing jobs of [ProcessingJobs](../media/ProcessingJobs.md#processing-jobs) between devices, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions).

## Operations

```
createJob:
  needs: Scope, stable job key, encrypted job details signed by the creating device.
  returns: The job, new or the existing one with that key. One that failed more than an hour ago is open again with the new details.
  errors: bindingMismatch when the details name another vault, another creator or another job key; signatureInvalid when no current contribute key of the sending device signs them.
listOffers:
  needs: The vault and the last job of the page before.
  returns: Jobs in the device's scope that are free, whose lease expired, or whose finished result no device holds derive for, the last offered as free again.
claimLease:
  needs: Job and device.
  returns: A lease with an epoch and expiry, or leaseTaken when another device holds an unexpired lease, the job has finished with a result that stands, or the job failed.
renewLease:
  needs: Job, lease epoch and the device that holds the lease.
  returns: A new expiry, or leaseLost when the lease expired, belongs to another device, or its epoch is not the current one.
submitResult:
  needs: Job, lease epoch, one to 64 sidecars, and the digests of the pieces that the result names.
  returns: Published, or stale when the lease or the state of the job no longer allows it.
  errors: grantDenied when the device or the signer of a sidecar does not hold derive; bindingMismatch when a sidecar names another vault, signer or job, or a source version and manifest digest that the service does not store; signatureInvalid, quotaExceeded.
failJob:
  needs: Job, lease epoch and an encrypted reason.
  returns: Released for another device or marked failed after its attempts. A lease that ran out counts as an attempt, so that a job that ends its worker is not offered for ever. leaseLost when the lease belongs to another device or its epoch is not the current one.
releaseLease:
  needs: Job, lease epoch and the device that holds the lease.
  returns: The job, free again, without a counted attempt, as when an owner pauses the worker. leaseLost when the lease belongs to another device or its epoch is not the current one.
publishSidecars:
  needs: Sidecars that the uploading client made itself, one to 64, signed by a device that holds derive, each bound to a stored version.
  returns: The sidecars stored in the derivative area of their version. A repeat stores nothing more.
  errors: quotaExceeded, signatureInvalid, bindingMismatch, grantDenied, targetUnavailable.
getSidecars:
  needs: A source version and, optionally, the output role.
  returns: Its sidecars whose signer still holds derive. A revoked worker's sidecars are never served. They come from any target that has them. The newest of each output role comes first, and one answer holds at most 64 MiB; what does not fit is left out. The pieces of a proxy are not listed.
  errors: targetUnavailable when a target failed and no other had the bytes, so that a preview is never called missing by mistake.
getSidecar:
  needs: The digest of a sidecar.
  returns: Its stored bytes, such as one piece of a proxy. One whose signer lost derive is answered as not found.
  errors: targetUnavailable.
listFragments:
  needs: The position after the page before.
  returns: The fragments of the search index of the whole vault, in the order in which they were stored, whose signer still holds derive, with the position for the next request.
  errors: targetUnavailable.
putWorkerNote:
  needs: An order of [HeadlessClient](../worker/HeadlessClient.md#headless-client) from a device that holds manage, or a report from the worker itself, encrypted and signed by the device that sends it.
  returns: Stored in the place of the one before. noteStale when the stored one has the same or a higher number.
  errors: bindingMismatch when the note names another vault, worker or signer, or a device that does not hold derive; signatureInvalid.
listWorkers:
  returns: The last order and the last report of each device that holds derive.
dropDerivatives:
  needs: The identifiers of the versions that an owner device purged, and the keys of the jobs that may still wait for them, since the service cannot read which version a job is for.
  returns: The count of derivatives deleted, with their jobs and the named jobs. A worker that still holds one of these jobs finds it gone.
  errors: targetUnavailable.
```

## Limits

```
attemptsBeforeFailure: 3
```

## Rules

- The service sees job identifiers, scope, state and lease holders, never the job kind, recipe or input.
- The operations need a grant: createJob needs contribute; listOffers, claimLease, renewLease, releaseLease, submitResult, failJob and publishSidecars need derive; getSidecars, getSidecar, listFragments and listWorkers need read; dropDerivatives needs manage.
- A sidecar is stored only when its signature verifies under a key of the sending device that holds derive and read, it names the vault and that device as its signer, and it names a source version and a manifest digest that the service stores. A sidecar of a result also names the job key of the job.
- A claim raises the epoch of the lease. Only the device that holds the lease, with its current epoch, renews it, submits its result or reports its failure.
- A result stands even when the pieces that it does not name cannot be deleted; those pieces stay until a later result of the version or a purge deletes them.
- The service cannot read a recipe. A worker that does not know the recipe of a job skips the job and never claims it.
- The service marks a job failed after 3 failed attempts and offers it again before that. A failed job is never offered or leased.
- A finished job whose every sidecar comes from a device that lost derive, such as a revoked worker, is offered again. Its result stays stored and is never served.
- Dropping the derivatives of a version deletes its sidecars from every storage target and from the index, and the jobs with them, so that no job is left without its result.
