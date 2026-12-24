# Device Protocol

## Description

The operations that relay pairing, deliver key envelopes and list devices, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions). Grants and revocations themselves travel as signed catalog revisions.

## Operations

### Create Pairing

```
needs: Device public keys, platform, requested scope and capabilities and the version of the fingerprint, where none means 1, signed with the new signing key. The vault is the one vault of the account unless the request names it.
returns: Request identifier, the version that the service relays, and the expiry, as [DevicePairing](../keys/DevicePairing.md#device-pairing) limits, the vault and its bootstrap, from which the new device reads the trust anchor of its fingerprint.
```

### List Pairings

```
needs: The vault.
returns: The pending requests, for an owner device.
```

### Get Pairing

```
needs: Request identifier.
returns: The request for an owner device, or its outcome for the new device.
```

### Decide Pairing

```
needs: Request identifier, approve or reject, and for approval the grant identifier of an accepted revision and the envelopes for the new device. The device that asked can withdraw its own request, signed with the key of the request.
returns: Consumed, or alreadyDecided, or expired.
errors: bindingMismatch when the grant does not name the keys of the request.
```

### Put Envelopes

#### Input

Envelopes for current grants, each with its access epoch.

#### Rules

- Only an owner device stores them. The service keeps them as opaque bytes and refuses one for a grant that is not current.
- They arrive before the revision that starts the epoch, so several of one epoch can exist. The device finds the right one by the signed history.

### Get Envelopes

```
needs: Device and scope.
returns: The opaque envelopes for that device's current grants.
```

### List Devices

```
returns: Devices of the vault with last-seen time, grant scope and state.
```

## Rules

- The service never decides a pairing. It only relays the owner device's decision and the signed grant.
- A pairing request is consumed once; a second decision fails.
- Before it relays an approval, the service checks that an accepted revision records a grant with the device keys of the request. This is a second line; the new device checks the grant itself.
