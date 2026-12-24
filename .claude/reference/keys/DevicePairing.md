# Device Pairing

## Description

How a new device joins a vault: it generates its own keys, and an existing owner device verifies them, approves a scope and signs a grant. The service only relays the request.

## Steps

- The new device signs in to the account and generates its device identity of [KeyRoles](./KeyRoles.md#key-roles) locally.
- It posts a pairing request with its public keys, its platform and the capabilities it asks for. The service returns a request identifier.
- Both devices compute the pairing fingerprint from the vault trust anchor, the request identifier, the device identifier and the device public keys. Only the new device shows it, as 20 base32 characters in groups of five.
- On an owner device the owner types the fingerprint that the new device shows. Approval is possible only when it matches the fingerprint the owner device computed. The owner then gives the device a recognisable label, and approves the capabilities that it asked for, or fewer where the client offers that choice.
- The owner device signs a grant of [Grants](./Grants.md#grants) over the vault scope at the current access epoch, and publishes it in a catalog revision. It wraps the scope access keys of the current epoch and of the earlier epochs for the new device, so that the device can read the older history.
- The new device verifies the grant against the trust anchor that entered its fingerprint, unwraps its keys and starts work.
- When a revocation began a new access epoch after the approval, the new device takes the envelope that the rotation made for its grant, as [Revocation.rotation](./Revocation.md#rotation) states. The envelope of the approval is then not enough.

## Limits

```
requestLifetimeMinutes: 10
fingerprintCharacters: 20
```

## Rules

- The new device has an action that copies the fingerprint it shows. The owner may paste that copy instead of typing it, and case, spaces and dashes do not count.
- The owner device never shows the fingerprint it computed and never fills it in, because an owner who could copy it from that screen would prove nothing. Both devices say that the code must come from the screen of the new device and not from a message of someone else.
- A pairing request expires after its lifetime and is consumed by one approval or one rejection. A second approval of the same request fails.
- The new device holds the pairing in progress only while its daemon runs, and holds one at a time: a second request replaces the first. After a restart of the daemon the person starts the pairing again, and the request that the pairing abandoned stays at the service until it expires or an owner device decides it.
- The owner device publishes no grant for a request that already ended. When the request ends after the grant was published and before the service took the approval, the owner device revokes the grant again and says that the request ended.
- The owner device refuses a request whose keys do not produce the fingerprint that the owner confirmed, and shows a pairing failed message that says the codes did not match.
- The new device refuses a grant whose device keys differ from its own, whose chain does not reach the trust anchor in its fingerprint, or which the verified head does not hold as current, and shows that the pairing was not approved by an owner device.
- Access approved only by the operator, an account role or a password reset is never accepted.
- The new device trusts the vault trust anchor from the pairing on first contact. It says so, and it keeps that anchor pinned.

## Level

The fingerprint length and the request lifetime are author defaults that the protocol review confirms.
