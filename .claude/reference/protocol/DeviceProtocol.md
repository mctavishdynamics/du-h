# Device Protocol

## Description

The operations that relay pairing, deliver key envelopes and list devices, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions). Grants and revocations themselves travel as signed catalog revisions.

## Operations

### Create Pairing

```
needs: Device public keys, platform, requested scope and capabilities, signed with the new signing key. The vault is the one vault of the account unless the request names it. The capabilities are a non-empty set from the list of [Grants](../keys/Grants.md#grants).
returns: Request identifier and expiry, as [DevicePairing](../keys/DevicePairing.md#device-pairing) limits, the vault and its bootstrap, from which the new device reads the trust anchor of its fingerprint.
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
needs: Request identifier, approve or reject, and for approval the grant identifier of an accepted revision and the envelope of the scope access keys for the new device.
returns: The decision, approved or rejected, once it is consumed.
errors: alreadyDecided when a decision was taken before, expired when the lifetime of the request passed, bindingMismatch when the grant does not name the keys and the capabilities of the request.
```

### Get Envelopes

```
needs: Device and scope.
returns: The opaque envelopes for that device's current grants, each with its grant identifier and access epoch.
```

### List Devices

```
returns: One entry for each grant that the history of the vault records, with the device, the grant identifier, its scope, capabilities and access epoch, the sealed label of the device, its state, and the time the service saw the device last.
```

## Rules

- The service never decides a pairing. It only relays the owner device's decision and the signed grant.
- A pairing request is consumed once; a second decision fails, also when two decisions arrive at the same time.
- Before it relays an approval, the service checks that an accepted revision records a grant with the device keys of the request, that no revision revoked it, and that the grant carries neither manage nor a capability that the request did not ask for. This is a second line; the new device checks the grant itself.
- The new device holds no grant yet, so its pairing request and its read of the outcome are signed with the signing key of the request. The other operations need a grant: listPairings and decidePairing need manage, getEnvelopes and listDevices need read.
- An owner device reads a request without the envelope and the grant identifier; those, with the access epoch, travel only to the new device.
- A request is expired once its lifetime passed, and the pending requests of a vault are the ones that have not expired.
- A decision names approve or reject, and an approval carries an age envelope.
- A revoked grant is listed with state revoked, and the last-seen time is absent for a device that the service never saw. The service relays the label of a grant unopened.
