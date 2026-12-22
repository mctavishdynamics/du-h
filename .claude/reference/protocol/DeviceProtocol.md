# Device Protocol

## Description

The operations that relay pairing, deliver key envelopes and list devices, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions). Grants and revocations themselves travel as signed catalog revisions.

## Operations

```
createPairing:
  needs: Device public keys, platform, requested scope and capabilities.
  returns: Request identifier and expiry, as [DevicePairing](../keys/DevicePairing.md#device-pairing) limits.
getPairing:
  needs: Request identifier.
  returns: The request for an owner device, or its outcome for the new device.
decidePairing:
  needs: Request identifier, approve or reject, and for approval the envelopes for the new device.
  returns: Consumed, or alreadyDecided, or expired.
getEnvelopes:
  needs: Device and scope.
  returns: The opaque envelopes for that device's current grants.
listDevices:
  returns: Devices of the vault with last-seen time, grant scope and state.
```

## Rules

- The service never decides a pairing. It only relays the owner device's decision and the signed grant.
- A pairing request is consumed once; a second decision fails.
