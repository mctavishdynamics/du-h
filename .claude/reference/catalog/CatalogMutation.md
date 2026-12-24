# Catalog Mutation

## Description

How clients change the tree under encrypted names: each change is a predecessor-conditional operation that the client validates against decrypted state, and a stale one is rebased or surfaces a conflict.

## Operations

- Create a folder, add a file version, rename, move, move to trash, restore from trash, restore a version and purge.
- The format also has a change of a folder's placement policy. Readers understand it, and no client makes it in v1.

## Capabilities

- Creating a folder or a file, adding a version, renaming, moving, moving to trash, restoring from trash and restoring a version need the contribute capability.
- Creating the root, purging, setting a placement policy and adding a storage root need the manage capability.

## Rules

- A writer authenticates the latest head that it can see, applies the operation to decrypted state, checks the rules of [NodeNames](../names/NodeNames.md#node-names) and [Node](./Node.md#node), and submits it against that head with a fresh operation identifier.
- When the head moved, the writer fetches and verifies the new revisions, applies its operation again to the new state and resubmits. It does this a small bounded number of times and then reports that the head moved, and nothing was changed.
- When a change that carries a new version fails to commit, the writer reloads and looks for the manifest digest of that version in the verified catalog. A version with that digest means that the change was published, and the writer reports the revision that committed it instead of the failure.
- When another device committed a new version of the same file since the version this writer started from, both are kept. The later version becomes a sibling named with the base name, a space, the words conflict from, the device label and the date in brackets, before the extension, as in report (conflict from laptop 2026-12-24).txt. A number follows when that name is taken. The client shows a conflict marker beside it until somebody renames or deletes it. No version is overwritten silently.
- An upload starts from the head that its device knew when the person gave it the file, and keeps that head until it ends, also over a restart. When the person decides again where it goes, it starts from the head of that moment.
- A move that would make a folder its own descendant is refused.
- A move into another scope checks the capabilities of the writer in both scopes before the source is retired.
- Compatible operations of one writer can go into one revision.
- Before it signs, a writer checks that its own grant holds the capability of every operation of the revision. The service cannot see operations, and every reader stops at a revision whose signer lacked one, so an unauthorized operation is refused on the device and never published.
- A reader rebuilds the tree from the verified revisions as [CatalogReplay](./CatalogReplay.md#catalog-replay) states.
- The service enforces only opaque preconditions: the predecessor revision and grants. It cannot sort or compare names.
