# Catalog Mutation

## Description

How clients change the tree under encrypted names: each change is a predecessor-conditional operation that the client validates against decrypted state, and a stale one is rebased or surfaces a conflict.

## Operations

- Create a folder, add a file version, rename, move, move to trash, restore from trash, restore a version, purge and change a folder's placement policy.

## Capabilities

- Creating a folder or a file, adding a version, renaming, moving, moving to trash, restoring from trash and restoring a version need the contribute capability.
- Creating the root, purging, setting a placement policy and adding a storage root need the manage capability.

## Rules

- A writer authenticates the latest head that it can see, applies the operation to decrypted state, checks the rules of [NodeNames](../names/NodeNames.md#node-names) and [Node](./Node.md#node), and submits it against that head with a fresh operation identifier.
- When the head moved, the writer fetches and verifies the new revisions, applies its operation again to the new state and resubmits. It does this a small bounded number of times and then reports that the head moved, and nothing was changed.
- When a change that carries a new version fails to commit, the writer reloads and looks for the manifest digest of that version in the verified catalog. A version with that digest means that the change was published, and the writer reports the revision that committed it instead of the failure.
- When another device committed a new version of the same file since the change was prepared, no version is lost: every version stays in the history of the file. A queued upload whose destination changed in that time asks the person through the choices of a name collision, as [UploadContract](../transfer/UploadContract.md#upload-contract) states. No client makes a sibling by itself.
- A move that would make a folder its own descendant is refused.
- A move into another scope checks the capabilities of the writer in both scopes before the source is retired.
- A move into a folder with another storage placement changes the catalog at once. Existing objects stay where they are until placement moves them; new versions use the new placement.
- Compatible operations of one writer can go into one revision.
- Before it signs, a writer checks that its own grant holds the capability of every operation of the revision. The service cannot see operations, and every reader stops at a revision whose signer lacked one, so an unauthorized operation is refused on the device and never published.
- A reader rebuilds the tree from the verified revisions as [CatalogReplay](./CatalogReplay.md#catalog-replay) states.
- The service enforces only opaque preconditions: the predecessor revision and grants. It cannot sort or compare names.
