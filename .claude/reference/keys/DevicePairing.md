# Device Pairing

## Description

How a new device joins a vault: it generates its own keys, and an existing owner device verifies them, approves a scope and signs a grant. The service only relays the request.

## Steps

- The new device signs in to the account and generates its device identity of [KeyRoles](./KeyRoles.md#key-roles) locally.
- It posts a pairing request with its public keys, its platform and the capabilities it asks for. The service returns a request identifier.
- Both devices compute the pairing fingerprint from the vault trust anchor, the request identifier, the device identifier and the device public keys with scrypt at N 32768, r 8 and p 1. Only the new device shows it, as 20 base32 characters in groups of five. The request names the version of this computation, which is 2.
- On an owner device the owner types the fingerprint that the new device shows. Approval is possible only when it matches the fingerprint the owner device computed. The owner then gives the device a recognisable label, and approves the capabilities that it asked for, or fewer. A client offers full access or limited access; limited access is every capability except manage.
- The owner device signs a grant of [Grants](./Grants.md#grants) over the vault scope at the current access epoch, and publishes it in a catalog revision. It wraps the scope access keys for the new device.
- A device of the owner asks for full access, except a browser that keeps nothing after its tab closes and a headless worker. The approval suggests full access for such a request, says what the device can do with it, and lets the owner give limited access instead. With full access the device becomes an owner device: the grant holds manage and every other capability, and the envelope holds the owner signing key too.
- The new device verifies the grant against the trust anchor that entered its fingerprint, unwraps its keys and starts work.
- When a revocation began a new access epoch after the approval, the new device takes the envelope that the rotation made for its grant, as [Revocation.rotation](./Revocation.md#rotation) states. The envelope of the approval is then not enough.

## Shared Vaults

- In the team-sharing phase, a device of an invited person joins a shared vault with the same steps. It signs in to the account of the person, and its request names the vault.
- The owner device shows the request with the name and the role that the owner gave in the invitation. It gives exactly the capabilities of that role, and refuses a request whose member or role does not match the sealed invitation.
- The request of a device of the owner names no person.

## Limits

```
requestLifetimeMinutes: 10
fingerprintCharacters: 20
fingerprintVersion: 2
```

## Rules

- The new device has an action that copies the fingerprint it shows. The owner may paste that copy instead of typing it, and case, spaces and dashes do not count.
- The owner device never shows the fingerprint it computed and never fills it in, because an owner who could copy it from that screen would prove nothing. Both devices say that the code must come from the screen of the new device and not from a message of someone else.
- An enrolled device with limited access can ask for full access. It posts a request with the keys that it has, and the owner types its fingerprint as for a new device.
- A device gets the owner signing key only when its request asked for it and the approval names it. An approval that names no capabilities never gives it. The new device uses the key only when it is the owner key of the verified history.
- The approval of an enrolled device that asks for full access offers no lesser choice: the owner approves it or rejects it.
- The envelope holds the scope access keys of every epoch, because the new device reads the whole retained history.
- A hostile service can choose keys on both sides, so what it needs is two inputs with the same fingerprint and not one that matches a given one. That takes about 2^50 tries, and scrypt makes each try fill 32 MiB of memory. Version 1 was a fast hash, with which the same number of tries was within reach of a large attacker.
- An owner device approves only a request with the present version of the fingerprint. It marks another one in the list and says on which device the app needs an update, whatever code is typed. A service that names a false version gains nothing by it. An owner device from before the versions computes the first fingerprint and says that the codes did not match. A new device stops when the service is too old to relay the version, and says that the service needs the update first.
- In a browser the page is the app: when it is the older of the two, its list offers to reload the page instead of an approval.
- An owner device also counts the lifetime by its own clock, from the moment it first saw the request. So a service cannot stretch the time in which it searches.
- A pairing request expires after its lifetime and is consumed by one approval or one rejection. A second approval of the same request fails.
- A new device that gives up withdraws its request and forgets its keys. A lost connection does not end the waiting before the request expires.
- The new device holds the pairing in progress only while its daemon runs, and holds one at a time: a second request replaces the first. After a restart of the daemon the person starts the pairing again, and the request that a stop abandoned stays at the service until it expires or an owner device decides it.
- The owner device publishes no grant for a request that already ended. When the request ends after the grant was published and before the service took the approval, the owner device revokes the grant again and says that the request ended.
- The owner device refuses a request whose keys do not produce the fingerprint that the owner confirmed, and shows a pairing failed message that says the codes did not match.
- Giving up on the new device drops its keys, so that no later approval brings anything to it, and withdraws the request. A service that does not answer for a while does not end the waiting: the device asks again until the request expires, and says how long that is.
- The new device refuses a grant whose device keys differ from its own, whose chain does not reach the trust anchor in its fingerprint, or for whose scope it does not have the keys of the current epoch, or which the verified head does not hold as current, and shows that the pairing was not approved by an owner device.
- Access approved only by the operator, an account role or a password reset is never accepted.
- The new device trusts the vault trust anchor from the pairing on first contact. It says so, and it keeps that anchor pinned. When the answer that says it is lost, the next question gets it again.

## Level

The fingerprint length and the request lifetime are author defaults that the protocol review confirms.
