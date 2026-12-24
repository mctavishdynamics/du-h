# Deployment Profiles

## Description

The supported ways to deploy the drive and the recovery guarantee of each. The same software and protocol serve all of them; they differ in who controls storage and whether an independent access path exists.

## Independent Access Check

- The owner gives the desktop daemon a read path that does not go through the service, such as read-only S3 credentials or a mounted copy of a store. The daemon keeps it in the local keystore and never sends it to the service. It refuses a read path that does not open.
- Every 7 days, and on request, the daemon lists the recovery root through that path, reads the latest exported revision and a sample of objects, and verifies them. The result and time feed the independently recoverable flag.
- The check verifies the history of the root from the trust anchor and requires its head to be the revision that this device verified. A fork, another revision at that number, or an object that does not authenticate fails the check.
- The covered revision is the highest revision up to which the root holds the manifest and every object of each version that the device retains. A manifest or an object that the root lacks does not fail the check by itself; it puts the covered revision before the version that lacks it. A check that covers no revision fails.
- After a passed check, the daemon confirms the covered revision, its digest and the count of objects that it sampled to the service for the storage target that the root copies, as the `confirmCoverage` operation of [CatalogProtocol](../protocol/CatalogProtocol.md#catalog-protocol) describes. The target is the one that the owner named for the read path, or the one whose location is the location of the root.
- The daemon keeps the last check of each read path.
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
  guarantee: The customer keeps list and read access to a bucket of its own, including needed object versions, checked without any application token. A change counts as saved only when it is in that bucket, as [CustomerStorage.kinds](../storage/CustomerStorage.md#kinds) describes.
  phase: managed-hosting
hostedWithMirror:
  guarantee: A continuous encrypted mirror to a storage of the customer. Every client shows the last covered revision and the bytes outstanding. What is not covered yet is lost with the service.
  phase: managed-hosting
hostedProviderOnly:
  guarantee: Recovery depends on the service. Every client marks the vault as dependent on the service and offers the export of [AccountLifecycle.dataExport](../trust/AccountLifecycle.md#data-export) into a store that the customer holds.
  phase: managed-hosting
```

## Hosted

- On a deployment that takes several accounts the service says which arrangement an account has: the bucket or the mirror of [CustomerStorage](../storage/CustomerStorage.md#customer-storage), or neither. The hosted profile that fits is the one of that arrangement, and the profiles of an own server do not fit there.
- A customer names a storage before the first vault or later. After a change of the arrangement the chosen profile differs from it, and the owner chooses again.
- The storage of the customer stands first among the locations in the kit and in the storage roots. The client reminds of a new kit file after the storage changed.
- The read path of the independent check leads to that storage with credentials that the customer never gives to the service. Until its check passed, every client says that recovery depends on the service, also for a bucket of the customer.
- An export into a folder is a copy of its day. It counts like every read path only while its check is valid.

## Choice

- The owner chooses the profile when a vault is created, in the browser, the desktop and the command line, and can choose again later on any owner device. The client offers only the profiles that exist and fit the kind of storage that the service names, and suggests the one of its first storage target.
- The client shows the guarantee of the chosen profile. The owner then agrees to depend on the service, as the rules below say. No client creates a vault with a chosen profile that does not fit or that nobody agreed to.
- The choice and the consent are one encrypted file in the system area of the vault, as the version limit is. Every device reads it, the service does not see it, and only what an owner device wrote counts.
- Whether the vault is independently recoverable comes from the checks of this device alone, never from the profile, the consent or a confirmation that the service reports. A browser has no read path, so it never says so.
- While a check of this device is valid, a choice needs no consent. When that check expires, fails or its read path goes, a choice without consent waits for the owner again.
- A vault without a choice, from an older client or a script, works as before. Its owner devices show that the choice waits, and what recovery depends on until then.
- When the storage of the service is no longer of the kind of the chosen profile, the client says so and asks for another choice.
- A client that does not know the chosen profile says that a newer version chose it, and never takes it for none.

## Rules

- Before a weaker profile is used, the owner confirms a text that says recovery depends on the operator until an independent copy or access path exists, and that a link issued by a service that no longer exists does not work.
- A temporary presigned URL, a login-only export or credentials held only by the operator never count as an independent path.
- No profile is advertised as recoverable without the operator until its independent check passed.
- The flagship managed offer includes an independent route by design.

## Level

The check interval and its expiry are author defaults.
