# Grants

## Description

A grant is a record signed by the vault authority that gives one device a scope, a set of capabilities and an access epoch. Grants and their revocations are part of the signed history, so any reader can decide what a signer was allowed to do at each revision.

## Fields

```
grantId: Random opaque identifier.
vaultId: The vault of the grant.
deviceId: The device that receives it.
devicePublicKeys: The signing key and the unwrapping key that pairing verified.
scope: The opaque scope identifier, either the vault root or a folder subtree. In v1 it is the vault scope.
capabilities: A set taken from the capability list below.
accessEpoch: The access epoch at which the grant was recorded. It is not a limit: the grant stays valid in later epochs.
expiry: Optional. A headless worker grant can end at a revision or a date that the owner chose; an interactive device grant has none.
label: The device label, encrypted with the catalog key of the vault scope.
signature: By the owner signing key that is valid at the revision that records the grant.
```

## Capabilities

```
read: Decrypt and download versions and derivatives in scope.
contribute: Upload versions, rename, move and trash inside the scope.
manage: Sign grants and revocations, sign deletion plans and maintenance for the scope, and add storage roots. Only owner devices hold it, always together with every other capability.
derive: Publish encrypted derivatives and index fragments for versions in scope.
verify: Read back versions for full verification and publish verification reports.
```

## Rules

- A grant takes effect at the catalog revision that records it, and a revocation at the revision that records the revocation. A record signed by a device is valid only between those revisions, and only for its capabilities and scope.
- A grant with an expiry in revisions is valid through that revision, and one with an expiry time through that time. A device that holds several grants has the capabilities of all of them.
- A catalog revision that records a grant with a capability that is not in the list, a second grant with the same identifier, or a revocation of a grant that no earlier revision recorded, is invalid.
- A client accepts a grant only when its signature chain reaches the owner trust anchor that the client pinned, its device keys equal the keys that pairing verified, the verified head holds it unrevoked, and it has the keys of the current epoch of its scope. A rotation after the approval leaves the grant valid: the keys of epochs that started after the grant reach the device in later envelopes for the same grant. It refuses any other grant and shows the device as not authorized.
- An approval by the operator, a service flag or an account role is never a grant.
- The envelopes of a grant hold only the scope access keys that its scope needs, for the device unwrapping key of the grant. A rotation of the access epoch adds an envelope and leaves the grant unchanged, as [Revocation.rotation](./Revocation.md#rotation) states.
- The service sees the device, scope, epoch, capabilities and expiry of each grant, and enforces them on each request as a second line.

## Keys

[KeyRoles](./KeyRoles.md#key-roles)
