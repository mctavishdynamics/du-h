# Local Search

## Description

Search over names, paths and extracted fields that runs entirely on authorized clients, with encrypted index fragments shared between them.

## Rules

- Each client decrypts names and paths and indexes them locally, together with fields extracted from content by an indexing job.
- A query is split into terms on whitespace. A term matches through the collision key of [NodeNames](../names/NodeNames.md#node-names), as do the names and paths of the index, so an item is found in any case and in any normalization form. Every term must match the path of an item. An item whose name is exactly the one term of the query comes first, then an item whose name holds every term, then an item that only its folder path matches, and items of one of these come in the order of their path. An item in trash is left out unless the query asks for trashed items, and then it comes last.
- Index fragments are shared between devices only as encrypted [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) records of their scope.
- Queries never leave the client. The service has no plaintext query, no search index and no global index of content hashes.
- The search view shows coverage: how many items of the scope are indexed, and whether a rebuild is running.
- A rebuild can be started from settings and runs in the background.
