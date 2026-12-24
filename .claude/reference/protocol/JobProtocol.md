# Job Protocol

## Description

The operations through which the service brokers opaque processing jobs of [ProcessingJobs](../media/ProcessingJobs.md#processing-jobs) between devices, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions).

## Operations

```
createJob:
  needs: Scope, stable job key, encrypted job details signed by the creating device.
  returns: The job as stored, new or the existing one with that key.
  errors: bindingMismatch when the details name another vault, another creator or another job key; signatureInvalid when no current contribute key of the sending device signs them.
listOffers:
  needs: The vault and the cursor of the page before.
  returns: Jobs in the device's scope that are free, whose lease expired, or whose finished result no device holds derive for, the last offered as free again.
claimLease:
  needs: Job and device.
  returns: A lease with an epoch and expiry, or leaseTaken when another device holds an unexpired lease, the job has finished with a result that stands, or the job failed.
renewLease:
  needs: Job, lease epoch and the device that holds the lease.
  returns: A new expiry, or leaseLost when the lease expired, belongs to another device, or its epoch is not the current one.
submitResult:
  needs: Job, lease epoch, one or more sidecars, and the digests of the pieces that the result names.
  returns: Published, or stale when the lease or the state of the job no longer allows it.
  errors: grantDenied when the device or the signer of a sidecar does not hold derive; bindingMismatch when a sidecar names another vault, signer or job, or a source version and manifest digest that the service does not store; signatureInvalid.
failJob:
  needs: Job, lease epoch and an encrypted reason.
  returns: Released for another device, or marked failed after its attempts. leaseLost when the lease belongs to another device or its epoch is not the current one.
publishSidecars:
  needs: Sidecars that the uploading client made itself, one to 64, signed by a device that holds derive, each bound to a stored version.
  returns: The sidecars stored in the derivative area of their version.
  errors: signatureInvalid, bindingMismatch, grantDenied, targetUnavailable.
getSidecars:
  needs: A source version and, optionally, the output role.
  returns: Its sidecars whose signer device and key still hold derive, in the order in which they were published: those of the asked role and any that names no role. A revoked worker's sidecars are never served. The pieces of a proxy are not listed. A sidecar whose bytes are unreadable or do not match its digest is left out.
getSidecar:
  needs: The digest of a sidecar.
  returns: Its stored bytes, such as one piece of a proxy. One whose signer lost derive, and one whose stored bytes do not match its digest, is answered as not found.
  errors: targetUnavailable.
dropDerivatives:
  needs: The identifiers of the versions that an owner device purged.
  returns: The count of derivatives deleted with their jobs.
  errors: targetUnavailable.
```

## Limits

```
attemptsBeforeFailure: 3
```

## Rules

- The service sees job identifiers, scope, state and lease holders, never the job kind, recipe or input.
- The operations need a grant: createJob needs contribute; listOffers, claimLease, renewLease, submitResult, failJob and publishSidecars need derive; getSidecars and getSidecar need read; dropDerivatives needs manage.
- A sidecar is stored only when its signature verifies under a key of the sending device that holds derive and read, it names the vault and that device as its signer, and it names a source version and a manifest digest that the service stores. A sidecar of a result also names the job key of the job. Storing the same sidecar twice stores it once.
- A claim raises the epoch of the lease. Only the device that holds the lease, with its current epoch, renews it, submits its result or reports its failure.
- A result stands even when the pieces that it does not name cannot be deleted; those pieces stay until a later result of the version or a purge deletes them.
- The service cannot read a recipe. A worker that does not know the recipe of a job skips the job and never claims it.
- The service marks a job failed after 3 failed attempts and offers it again before that. A failed job is never offered or leased.
- A finished job whose every sidecar comes from a device that lost derive, such as a revoked worker, can be leased again. Its result stays stored and is never served, and a new result adds to the sidecars of that version.
- Dropping the derivatives of a version deletes its sidecars from every storage target and from the index, and the jobs of those sidecars with them, so that no job is left without its result.
