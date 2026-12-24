# Local Search

## Description

Search over names, paths and the content of files that runs entirely on authorized clients.

## Rules

- Each client decrypts names and paths and indexes them in its memory, again whenever the verified catalog changed.
- A query is split into terms on whitespace. A term matches through the collision key of [NodeNames](../names/NodeNames.md#node-names), as do the names and paths of the index, so an item is found in any case and in any normalization form. Every term must match the path of an item, or stand inside one word of a field of its current version. An item whose name is exactly the one term of the query comes first, then an item whose name holds every term, then an item that only its folder path matches, then an item that needs its content, with the name of the field, and items of one of these come in the order of their path. An item in trash is left out unless the query asks for trashed items, and then it comes last.
- The fields of a file come from an indexing job of [ProcessingJobs](./ProcessingJobs.md#processing-jobs) with the content index recipe of [DerivativeRecipes](./DerivativeRecipes.md#derivative-recipes). They are shared between the devices only as fragments, which are encrypted [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) records of their version.
- Each client opens the fragments itself, and only those that pass every check that a derivative passes before it is shown. Thus what a revoked worker extracted finds nothing, also on a device that had it already.
- A device keeps the fragments on its disk only as the encrypted records, and a lock drops what it opened. A purge deletes the fragments of the version, and every device drops its own copy when it sees the purge.
- Queries never leave the client. The service has no plaintext query, no search index and no global index of content hashes.
- The search view shows how many items of the scope are indexed, and for how many files of a covered kind the content is.
- A file from before a device could index it gets its fragment when the owner starts a rebuild. The rebuild reads every fragment again and asks for those that are missing. It runs in the background, starts from the settings or the command line, and shows that it runs. A search uses the former index until the new one is complete.

## Fields

```
text: The words of plain text, Markdown, reStructuredText, Org, TeX, CSV, TSV and log files, of PDF files, and of the documents of office programs in the Office Open XML and OpenDocument forms.
tags: The title, author, artist, album and similar tags of documents, pictures, songs and videos, with the camera and the time of a picture. The position of a picture is never extracted.
bound: A fragment holds a bounded number of distinct words. When a file has more, only the beginning is indexed, and the index says for how many files that is so.
others: A file of any other kind is found by its name and path alone.
```
