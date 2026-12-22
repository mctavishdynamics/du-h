# Snapshot

## Description

A consistent encrypted image of the whole namespace at one authenticated revision, so that recovery can start from it instead of replaying every revision.

## Record Type

snapshot

## Binds

The vault, the revision number and digest that it reproduces, the authority state at that revision and the digests of the referenced manifests, under an owner device signature.

## Readable By

Holders of the vault catalog key and the recovery recipient.

## Rules

- A record starts with its record type and format version, which a reader checks before it decodes anything else.
- A reader bounds the size of a record, the count of its entries and the depth of its nesting before it allocates or decodes.
- A signature covers the exact encoded bytes and a context string of the record type, so that a record of one type can never pass as another.
- An unknown field marked critical makes the record unreadable with a clear unsupported format error. An unknown field that is not critical is ignored and kept.
- A record never carries a name, a path, an extension, a MIME type, a plaintext digest or user metadata outside its encrypted part, and its storage object carries none in headers or tags.
- Only an owner device with the manage capability over the whole vault writes a snapshot. The service may merge opaque batches for transport but never writes or changes one.
- A reader verifies that a snapshot equals the replay of the history up to its revision whenever that history is present, and uses the snapshot alone only when older revisions were pruned.
- Recovery works when no snapshot exists. v1 keeps the full signed history and prunes nothing, so a v1 reader verifies each snapshot against its replay and reports whether it matches; a snapshot never changes what it restores or its outcome.
- The image holds every node that is not purged, with its parent, name, flags, modification time, versions that are not purged, the current version, trash state and placement policy, in one canonical encoding, so that every reader rebuilds the same bytes from its own replay.
- Snapshots carry the authority chain and revocation evidence, so that a later pruning of older revisions keeps signature checks and recovery working.
