# Deployment Profiles

## Description

The supported ways to deploy the drive and the recovery guarantee of each. The same software and protocol serve all of them; they differ in who controls storage and whether an independent access path exists.

## Independent Access Check

- The owner gives the desktop daemon a read path that does not go through the service, such as read-only S3 credentials or a mounted copy of a store. The daemon keeps it in the local keystore and never sends it to the service. It refuses a read path that does not open.
- Every 7 days, and on request, the daemon lists the recovery root through that path, reads the latest exported revision and a sample of objects, and verifies them. The result and time feed the independently recoverable flag.
- The check verifies the history of the root from the trust anchor and requires its head to be the revision that this device verified. A fork, another revision at that number, or an object that does not authenticate fails the check.
- The covered revision is the highest revision up to which the root holds the manifest and every object of each version that the device retains. A manifest or an object that the root lacks does not fail the check by itself; it puts the covered revision before the version that lacks it. A check that covers no revision fails.
- After a passed check, the daemon confirms the covered revision, its digest and the count of objects that it sampled to the service for the storage target that the root copies, as the `confirmCoverage` operation of [CatalogProtocol](../protocol/CatalogProtocol.md#catalog-protocol) describes. The target is the one that the owner named for the read path, or the one whose location is the location of the root.
- The daemon keeps the last check of each read path. It reports the highest covered revision of a passed check that is younger than 14 days, with the read path and the time of the check, as the independent evidence of the device.
- A check older than 14 days, or a failed one, clears that flag.

## Profiles

```
selfHostedOwnerS3:
  guarantee: The reader restores directly with owner-controlled read access, even with the server destroyed.
  phase: v1
localEncryptedStore:
  guarantee: The reader accepts a copy of the object directory. Losing the only disk loses the only copy; the client says so and recommends a replica.
  phase: v1
hostedCustomerBucket:
  guarantee: The customer keeps list and read access, including needed object versions, checked without any application token.
  phase: managed-hosting
hostedWithMirror:
  guarantee: A continuous encrypted mirror to customer storage or another independently controlled route. The interface shows the last covered revision and the bytes outstanding.
  phase: managed-hosting
hostedProviderOnly:
  guarantee: Recovery depends on the service. The interface marks it as service-dependent and offers export to a customer-held store.
  phase: managed-hosting
```

## Rules

- Before a weaker profile is used, the owner confirms a text that says recovery depends on the operator until an independent copy or access path exists, and that a link issued by a service that no longer exists does not work.
- A temporary presigned URL, a login-only export or credentials held only by the operator never count as an independent path.
- No profile is advertised as recoverable without the operator until its independent check passed.
- The flagship managed offer includes an independent route by design.

## Level

The check interval and its expiry are author defaults.
