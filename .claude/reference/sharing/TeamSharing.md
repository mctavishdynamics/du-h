# Team Sharing

## Description

Sharing folders with named people in a small team. A shared folder is a vault of its own that belongs to the same owner, and each client shows it as a folder beside the own files.

## Phase

team-sharing

## Shared Vault

- A shared folder has its own identifier, trust anchor, keys, history and recovery kit, in archive format 1. No key of the other files of the owner exists in it, so a grant in it opens nothing else.
- The service keeps a mark that a vault is shared. The mark never changes, and a vault without it takes no people.
- What it stores counts for the quota of the owner, together with the other vaults of the owner.
- Each device has its own identity in each shared vault. The own devices of the owner join a shared vault as every device does.

## People

- The owner invites a person by name and role. The invitation is a code that the owner gives to the person outside the service. It works once, for the account that uses it first, within its lifetime.
- The invitation is what allows a further account at the service. An account that no invitation allowed finds nothing there, and creates no vault on a deployment of one owner.
- The name of the person is sealed with the catalog key of the shared vault, together with the role and the identifier of the member, so that the service cannot change the role that the owner chose.
- After the invitation each device of the person asks to join, and an owner device approves each one by its fingerprint, as [DevicePairing](../keys/DevicePairing.md#device-pairing) states. The invitation alone opens nothing.
- The signed label of a grant names the person, so that an owner device finds every device of a person in the signed history and not in a list of the service.
- A role does not change. The owner removes the person and invites again with the other role.

## Roles

```
read: Uses the read capability of [Grants](../keys/Grants.md#grants).
contribute: Adds contribute. Such a person adds, updates, renames, moves and trashes in the shared vault. Contributions land in the vault of the owner.
manage: The devices of the person become owner devices of the shared vault, and of nothing else. They invite, approve and remove people, purge and sign deletion plans there. They hold its signing key, so the owner gives this role only to a person who may act for the owner in that folder.
```

## Limits Of Manage

- Honest clients and the service refuse a change by a person with manage that removes a device of the owner or pins another recovery recipient, so that the kit of the owner keeps its reach. The archive format itself cannot tell the two kinds of owner device apart.

## Membership

- The service keeps the members of each shared vault as a second line behind the signed grants. It answers a request only when the account is a present member, an owner device approved this device for this account, the role allows the action, and a signed grant allows it too.
- A signed revocation counts whatever the list says. A member of the list without a valid grant gets nothing beyond the pairing.
- For an account that is not a member, a shared vault answers not found, as every vault of another account does.
- Nothing in an answer about a shared vault tells a member of the other vaults of the owner. A member sees no use or limit of the storage of the whole deployment, and a refusal for lack of room says only that the storage of the owner is full.

## Removal

- One signed revision revokes every device of the person and begins a new access epoch, as [Revocation](../keys/Revocation.md#revocation) states. The membership at the service ends after that revision.
- The client of the removed person erases the keys and the caches of that shared vault alone, once the signed history proves the removal.
- The person keeps what was downloaded or copied before, and may keep earlier keys. The client says so before the owner confirms.
- A person can leave. The service then answers nothing more to that account, and the owner is told to revoke the devices.

## Making Shared

- A new shared folder can start empty. A folder of a vault becomes shared by a move into a new shared vault.
- A move between vaults downloads and verifies each file, uploads it again under the keys of the destination through the ordinary upload contract, compares the content at the destination, and only then moves the source to trash.
- The move is recorded before it starts and goes on after an interruption. It never trashes a file that is not verified at the destination, or that changed since. While it is not complete the client says that files are in both places.
- Earlier versions stay with the source in its trash. The client says so before the move.
- A move to a wider audience names each person who gains access and starts only after a confirmation.

## Recovery

- The [RecoveryKit](../keys/RecoveryKit.md#recovery-kit) of a shared vault is kept without a passphrase as an ordinary file in the main vault of the owner, in the folder Recovery keys of shared folders. The one offline kit of the owner restores the main vault, and the kit found there restores the shared one.
- A shared vault is ready for people only after that file is stored in the main vault. A rotation of its recovery key stores the new kit before it counts as finished, and keeps the earlier one.
- Whoever can read the main vault can therefore read each shared vault of the owner.

## Clients

- Each client shows the shared folders beside the own files, with who has access and whether this person may change them.
- Locking, unlocking and erasing one vault never touches the state of another, except that the lock command and the unlock of the main vault act on all vaults of the computer.

## Rules

- A recipient is verified by a fingerprint compared out of band, as in [DevicePairing](../keys/DevicePairing.md#device-pairing), because the service directory is untrusted.
- Before a contributor's first upload, the client tells the contributor that the owner's offline recovery path covers everything contributed into the shared vault.
- A viewer cannot replace a file or produce an authoritative commit.
- A path string or a URL never substitutes for a cryptographic grant.
- The service sees that accounts share a vault, with which roles, and the sizes and times of the changes, as [ObservableMetadata](../trust/ObservableMetadata.md#observable-metadata) lists.
- Public upload portals and anonymous links are not part of this phase.

## Limits

```
invitationLifetimeDays: 7
invitationSecretBytes: 32
```
