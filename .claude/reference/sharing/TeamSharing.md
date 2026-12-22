# Team Sharing

## Description

Sharing selected folders of an owner's vault with named people in a small team, through grants that wrap only the selected keys.

## Phase

team-sharing

## Grants

```
read: Uses the read capability of [Grants](../keys/Grants.md#grants).
contribute: Adds contribute. Contributions land in the owner's vault.
manage: Adds manage for the shared scope. It cannot reach outside it.
```

## Rules

- A recipient is verified by a fingerprint compared out of band, as in [DevicePairing](../keys/DevicePairing.md#device-pairing), because the service directory is untrusted.
- A share wraps only the scope keys of the selected folder for the recipient's devices.
- Before a contributor's first upload, the client tells the contributor that the owner's offline recovery path covers everything contributed into the owner's vault.
- A viewer cannot replace a file or produce an authoritative commit.
- Each move across scopes checks access again. A move to a wider audience needs explicit confirmation that names who gains access, and re-encrypts when the destination policy needs new keys.
- A path string or a URL never substitutes for a cryptographic grant.
- Public upload portals and anonymous links are not part of this phase.
