# Snapshot

## Description

A consistent encrypted image of the whole namespace at one authenticated revision, so that recovery can start from it instead of replaying every revision.

## Record Type

snapshot

## Binds

The vault, the revision number and digest that it reproduces, the signer device, the creation time, the scope and access epoch whose catalog key encrypts the image, the authority state at that revision with the authority entries of every revision up to it, the digests of the referenced manifests and the encrypted image, under an owner device signature.

## Readable By

Holders of the vault catalog key and the recovery recipient.

## Rules

- A record starts with its record type and format version, which a reader checks before it decodes anything else.
- A reader bounds the size of a record, the count of its entries and the depth of its nesting before it allocates or decodes.
- A signature covers the exact encoded bytes and a context string of the record type, so that a record of one type can never pass as another.
- The digest of a record covers all of its bytes, its signatures included.
- An unknown field marked critical makes the record unreadable with a clear unsupported format error. An unknown field that is not critical is ignored and kept.
- A record never carries a name, a path, an extension, a MIME type, a plaintext digest or user metadata outside its encrypted part, and its storage object carries none in headers or tags.
- Only an owner device with the manage capability over the whole vault writes a snapshot. The service may merge opaque batches for transport but never writes or changes one.
- A reader verifies that a snapshot equals the replay of the history up to its revision whenever that history is present, and uses the snapshot alone only when older revisions were pruned.
- Recovery works when no snapshot exists. v1 keeps the full signed history and prunes nothing, so a v1 reader verifies each snapshot against its replay and reports whether it matches.
- A lost revision makes every later one unreachable. For that case the owner can name a snapshot above the verified head as the start of a restore. The reader never chooses one by itself, names those that can be used, checks the authority chain of the snapshot from the trust anchor of the kit, its signer and its image, follows the revisions after it, and always reports an incomplete history.
- A snapshot carries its catalog key wrapped for the recovery recipient, so that it opens without the revision that introduced the key.
- A reader verifies a snapshot in this order and reports the first failure. The snapshot is of the selected history at its revision with that digest; its signer holds the manage capability over the vault scope at its revision, at its creation time, under the grant rules of [HistoryVerification](../publication/HistoryVerification.md#history-verification); its authority entries are those of the history; the history replays to its revision, and a key that the reader holds opens the catalog of its scope and access epoch and the image; the image equals the replay of the history byte for byte, and the manifest digests are those of that image.
- A reader reports each snapshot with one of these outcomes: matches the replay; is not applicable, for another vault or a revision that the selected history does not have at that digest; does not verify, for a signer without manage or authority entries that are not those of the history; cannot be opened, for a history that does not replay to its revision or a key or image that the reader cannot open; does not match the replay, for an image or a manifest list that differs. The report names the revision and the outcome in those words, followed by the reason when the outcome is not a match.
- A reader reports the snapshots of the vault in ascending order of revision number and then digest.
- The image holds every node that is not purged, with its parent, name, flags, modification time, versions that are not purged, the current version, trash state and placement policy, in one canonical encoding, so that every reader rebuilds the same bytes from its own replay.
- Snapshots carry the authority chain and revocation evidence, so that a later pruning of older revisions keeps signature checks and recovery working.
- The authority entries are those of every revision from the first to the snapshot's revision, in history order, each with the number of its revision.
- The manifest digests are those of the versions in the image, in ascending order and without repeats.
