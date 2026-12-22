# Device Protocol

## Description

The operations that relay pairing, deliver key envelopes and list devices, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions). Grants and revocations themselves travel as signed catalog revisions.

## Operations

```
createPairing:
  needs: Device public keys, platform, requested scope and capabilities, signed with the new signing key. The vault is the one vault of the account unless the request names it.
  returns: Request identifier and expiry, as [DevicePairing](../keys/DevicePairing.md#device-pairing) limits, the vault and its bootstrap, from which the new device reads the trust anchor of its fingerprint.
listPairings:
  needs: The vault.
  returns: The pending requests, for an owner device.
getPairing:
  needs: Request identifier.
  returns: The request for an owner device, or its outcome for the new device.
decidePairing:
  needs: Request identifier, approve or reject, and for approval the grant identifier of an accepted revision and the envelopes for the new device.
  returns: Consumed, or alreadyDecided, or expired.
  errors: bindingMismatch when the grant does not name the keys of the request.
getEnvelopes:
  needs: Device and scope.
  returns: The opaque envelopes for that device's current grants.
listDevices:
  returns: Devices of the vault with last-seen time, grant scope and state.
```

## Rules

- The service never decides a pairing. It only relays the owner device's decision and the signed grant.
- A pairing request is consumed once; a second decision fails.
- Before it relays an approval, the service checks that an accepted revision records a grant with the device keys of the request. This is a second line; the new device checks the grant itself.
