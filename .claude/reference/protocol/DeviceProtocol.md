# Device Protocol

## Description

The operations that relay pairing, deliver key envelopes and list devices, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions). Grants and revocations themselves travel as signed catalog revisions.

## Operations

### Create Pairing

```
needs: Device public keys, platform and requested capabilities, signed with the new signing key. The vault is the one vault of the account unless the request names it. The capabilities are a non-empty set from the list of [Grants](../keys/Grants.md#grants). The request names no scope, because a grant of v1 is over the vault scope.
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
needs: Request identifier, approve or reject, and for approval the grant identifier of an accepted revision and the envelope for the new device with the scope access keys of the current and the earlier access epochs.
returns: The decision, approved or rejected, once it is consumed.
errors: alreadyDecided when a decision was taken before, expired when the lifetime of the request passed, bindingMismatch when the grant does not name the keys and the capabilities of the request.
```

### Get Envelopes

```
needs: The vault. The device is the one that the signature of the request names.
returns: Every opaque envelope that the service holds for that device's current grants, each with its grant identifier and access epoch.
```

### Put Envelopes

```
needs: The vault and a list of envelopes, each with its grant identifier, its access epoch and the opaque bytes, as [Revocation.rotation](../keys/Revocation.md#rotation) describes. The device holds manage.
returns: Stored. A repeat with the same bytes changes nothing.
errors: bindingMismatch when a grant is not a current grant of the vault. epochOutOfRange when the access epoch is neither the current one nor the next. tooManyEnvelopes when a grant has 1024 envelopes for one access epoch. Rotations that fail leave envelopes behind, so a low bound would block a revocation.
```

### List Devices

```
returns: One entry for each grant that the history of the vault records, with the device, the grant identifier, its scope, capabilities and access epoch, the sealed label of the device, its state, and the time the service saw the device last.
```

## Rules

- The service never decides a pairing. It only relays the owner device's decision and the signed grant.
- A pairing request is consumed once; a second decision fails, also when two decisions arrive at the same time.
- Before it relays an approval, the service checks that an accepted revision records a grant with the device keys of the request, that no revision revoked it, and that the grant carries neither manage nor a capability that the request did not ask for. This is a second line; the new device checks the grant itself.
- The new device holds no grant yet, so its pairing request and its read of the outcome are signed with the signing key of the request. The other operations need a grant: listPairings, decidePairing and putEnvelopes need manage, getEnvelopes and listDevices need read.
- An owner device reads a request without the envelope and the grant identifier; those, with the access epoch, travel only to the new device.
- A request is expired once its lifetime passed, and the pending requests of a vault are the ones that have not expired.
- A decision names approve or reject, and an approval carries an age envelope.
- Envelopes are only added. An envelope never replaces another one. A second one with other bytes for the same grant and access epoch, such as after a rotation that did not commit, is kept beside the first, and getEnvelopes returns both.
- A revoked grant is listed with state revoked, and the last-seen time is absent for a device that the service never saw. The service relays the label of a grant unopened.
