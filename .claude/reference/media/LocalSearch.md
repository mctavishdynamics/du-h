# Local Search

## Description

Search over names, paths and extracted fields that runs entirely on authorized clients, with encrypted index fragments shared between them.

## Rules

- Each client decrypts names and paths and indexes them locally, together with fields extracted from content by an indexing job.
- Index fragments are shared between devices only as encrypted [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) records of their scope.
- Queries never leave the client. The service has no plaintext query, no search index and no global index of content hashes.
- The search view shows coverage: how many items of the scope are indexed, and whether a rebuild is running.
- A rebuild can be started from settings and runs in the background.
