# Catalog Replay

## Description

How a reader rebuilds the tree of a vault at one revision from the decrypted bodies of the verified revisions, and what it does with a revision or an operation that breaks a rule.

## Opening

A reader opens the body of a revision with the catalog key of its scope and access epoch. It finds that key in the catalog key envelopes that the revisions carry, or in a supplementary [KeyEnvelopeRecord](../archive/KeyEnvelopeRecord.md#key-envelope-record) whose owner record is that revision, and it opens the envelope with the scope access key of that scope and epoch or with the recovery identity of the recovery epoch that the envelope names.

## Rules

- A reader applies the operations of the verified revisions in history order, from revision 1 on, or on the state that a verified continuation or snapshot carries.
- Replay stops at the first revision whose body the reader cannot open, whose signer lacked the capability that [CatalogMutation](./CatalogMutation.md#catalog-mutation) requires for one of its operations or for a storage root that it adds, or whose operation names a manifest digest that the signed header of the revision does not bind. Such a revision is invalid as a whole. The tree stays at the last revision that applied, and the reader reports that revision and the reason.
- An operation that breaks a tree rule is skipped and recorded with its revision and the reason. The other operations of that revision, its storage roots and its revision number still apply.
- A node identifier is never zero and is never used for a second node.
- Only revision 1 creates the root, and it creates it once. No other operation names the root.
- An operation that names a parent names a folder that exists and is not purged.
- A move that would make a folder its own descendant is skipped.
- A node that is in trash is not moved to trash again. A restore from trash names a folder as its parent, or returns the node to its original parent.
- A version restore names a version of that file that is not purged, with the manifest digest of that version.
- A purge of a node purges its versions and every descendant of it.
- A placement policy is set on a folder only.
- Replay keeps the exact bytes of a name and refuses no name. The rules of [Node](./Node.md#node) and [FileVersion](./FileVersion.md#file-version) hold of the tree that results.
