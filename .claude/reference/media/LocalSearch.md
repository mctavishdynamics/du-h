# Local Search

## Description

Search over names and paths that runs entirely on authorized clients.

## Rules

- Each client decrypts names and paths and indexes them in its memory, again whenever the verified catalog changed. V1 does not index the content of files.
- A query is split into terms on whitespace. A term matches through the collision key of [NodeNames](../names/NodeNames.md#node-names), as do the names and paths of the index, so an item is found in any case and in any normalization form. Every term must match the path of an item. An item whose name is exactly the one term of the query comes first, then an item whose name holds every term, then an item that only its folder path matches, and items of one of these come in the order of their path. An item in trash is left out unless the query asks for trashed items, and then it comes last.
- Fields extracted from content come with an indexing job of [ProcessingJobs](./ProcessingJobs.md#processing-jobs). Its index fragments are then shared between devices only as encrypted [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) records of their scope.
- Queries never leave the client. The service has no plaintext query, no search index and no global index of content hashes.
- The search view shows how many items of the scope are indexed.

## Not Built Yet

- Each item here is specified and not built, and nothing may claim that it exists.
- The fields extracted from content, with the indexing job and the encrypted index fragments that the devices share.
- The search view shows whether a rebuild of the index is running, and a rebuild can be started from settings and runs in the background.
