# Device Protocol

## Description

The operations that relay pairing, deliver key envelopes and list devices, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions). Grants and revocations themselves travel as signed catalog revisions.

## Operations

### Create Pairing

```
needs: Device public keys, platform, requested capabilities and the version of the fingerprint, where none means 1, signed with the new signing key. The vault is the one vault of the account that is not shared, unless the request names it. The capabilities are a non-empty set from the list of [Grants](../keys/Grants.md#grants). The request names no scope, because a grant of v1 is over the vault scope.
returns: Request identifier, the version that the service relays, and the expiry, as [DevicePairing](../keys/DevicePairing.md#device-pairing) limits, the vault and its bootstrap, from which the new device reads the trust anchor of its fingerprint.
errors: tooManyPairings, with a retry-after time, when the vault already holds its limit of unexpired pending requests.
```

### List Pairings

```
needs: The vault.
returns: The pending requests, for an owner device.
```

### Get Pairing

#### Needs

Request identifier.

#### Returns

The request for an owner device, or its outcome for the new

##### Device

the grant identifier, the access epoch and the envelope.

### Decide Pairing

```
needs: Request identifier, approve or reject, and for approval the grant identifier of an accepted revision and the envelopes for the new device. The device that asked can withdraw its own request, signed with the key of the request.
returns: The decision, once it is consumed.
errors: alreadyDecided when a decision was taken before, expired when the lifetime of the request passed, bindingMismatch when the grant does not name the keys of the request or gives more than the capabilities that it asks for.
```

### Put Envelopes

#### Input

Envelopes for current grants, each with its access epoch.

#### Rules

- Only an owner device stores them. The service keeps them as opaque bytes and refuses one for a grant that is not current.
- They arrive before the revision that starts the epoch, so several of one epoch can exist. The device finds the right one by the signed history.
- The service keeps the newest 8 for each grant and epoch and drops older ones, so attempts that failed never block a later revocation. Each attempt follows a new read of the history, so the envelope of a revision that was accepted is among the newest.

### Get Envelopes

```
needs: The vault. The device is the one that the signature of the request names.
returns: The opaque envelopes for that device's current grants, each with its grant identifier and access epoch.
```

### Invite Member

```
needs: In the team-sharing phase, a shared vault, the role, the sealed name, the member identifier and the digest of the secret of the invitation, from an owner device.
returns: The time at which the invitation ends.
```

### Accept Invitation

```
needs: The vault and the secret, from the account that joins. It is consumed once.
errors: notFound for a wrong, used, ended or withdrawn invitation, without a word on which of them it is.
```

### List Members

```
returns: The members of the vault with role, state, sealed name and devices, for a device with read.
```

### Remove Member

```
needs: An owner device, or the account of the member itself. It ends the membership and the pending requests of that account.
```

### List Memberships

```
returns: The vaults that the account of the session owns or is a member of, with role and state.
```

### List Devices

```
returns: One entry for each grant that the history of the vault records, with the device, the grant identifier, its scope, capabilities and access epoch, the sealed label of the device, its state, and the time the service saw the device last.
```

## Rules

- The service never decides a pairing. It only relays the owner device's decision and the signed grant.
- A pairing request is consumed once; a second decision fails, also when two decisions arrive at the same time.
- Before it relays an approval, the service checks that an accepted revision records a grant with the device keys of the request, that no revision revoked it, and that the grant carries no capability that the request did not ask for. This is a second line; the new device checks the grant itself.
- The new device holds no grant yet, so its pairing request, its read of the outcome and its withdrawal are signed with the signing key of the request. listPairings, decidePairing and putEnvelopes need manage, getEnvelopes and listDevices need read.
- An owner device reads a request without the envelope and the grant identifier; those, with the access epoch, travel only to the new device.
- A revoked grant is listed with state revoked, and the last-seen time is absent for a device that the service never saw. The service relays the label of a grant unopened.
