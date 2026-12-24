# Catalog Revision

## Description

One signed step of the history of a vault: namespace changes, version changes and authority changes, chained to its predecessor. It is the portable commit that offline recovery trusts.

## Record Type

revision

## Binds

The vault, the revision number, the digest of the predecessor revision, the operation identifiers, the reservation identifier, the signer device, the access and recovery epochs and the digests of every manifest it references anew, including those that a restore from trash or a version restore makes current again, under one device signature.

## Readable By

Its public header by the service and storage. Its encrypted body by holders of the scope catalog key and by the recovery recipient.

## Rules

- A record starts with its record type and format version, which a reader checks before it decodes anything else.
- A reader bounds the size of a record, the count of its entries and the depth of its nesting before it allocates or decodes.
- A signature covers the exact encoded bytes and a context string of the record type, so that a record of one type can never pass as another.
- An unknown field marked critical makes the record unreadable with a clear unsupported format error. An unknown field that is not critical is ignored and kept.
- A record never carries a name, a path, an extension, a MIME type, a plaintext digest or user metadata outside its encrypted part, and its storage object carries none in headers or tags.
- Revision n has exactly one predecessor, revision n minus one. The first revision follows the bootstrap.
- A revision is valid only when its signer held a grant with the capabilities for every change in it at that point of the history.
- Authority changes are signed by an owner device. A worker or a viewer can never sign one.
- Two valid revisions with the same predecessor are a fork.
- Only an owner device starts an access epoch or writes catalog key envelopes, and an epoch is always the one after the epoch of the predecessor. Anybody else could close the vault with a key that nobody has.
- Whether a revision belongs to the history follows from its public header alone. When its body cannot be opened, or holds an operation that its signer may not do, the catalog ends before it until an owner device repairs the history.

## Body

```
namespace: Node creations, names, parents, moves, trash, restores from trash and purge markers.
versions: Current and retained versions of each file, version restores and conflict siblings.
authority: Grants and revocations of [Grants](../keys/Grants.md#grants), successor owner keys, recovery recipient pins, storage root records and witness keys.
replicas: References to replica inventories and signed location records.
continuation: When present, a declared continuation after a lost head, naming the lost head digest.
```
