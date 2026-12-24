# Vault Reading

## Description

How a reader finds a vault across read-only sources, loads and authenticates the records that they hold, and reports each problem with the copy that has it.

## Sources

- A reader only reads. It lists and reads the objects of the given sources and writes nothing to them.
- A reader takes one or more sources at once. Each source is a storage root of [ArchiveFormat](./ArchiveFormat.md#archive-format) or a replica of one, and a vault can be whole in one source and partial in another.
- A server-local source is a directory of files below its root, and the keys of [ArchiveFormat](./ArchiveFormat.md#archive-format) are the relative paths of those files. A reader refuses a key that is absolute, or that has an empty component, a `.` or a `..`. It ignores an entry whose name starts with a dot, and an entry that is not a file.
- A source that cannot be listed or read is an access problem of that source. The reader goes on with the other sources.

## Discovery

- A reader reads the bootstrap object of the vault at the discovery key from every source, with a bound on its size.
- Sources whose bootstraps verify and differ are conflicting histories.
- A [BootstrapRecord](./BootstrapRecord.md#bootstrap-record) that names another vault, or whose trust anchor is not the anchor of the kit, is a wrong key.
- When no source gives a usable bootstrap and a source holds records of the vault, the copy in the kit stands in for it, and the loss is reported.
- When there is no such copy either, the reader reports the first of these cases that applies: insufficient access, when no source can be read; unsupported format, when a source holds a bootstrap that needs a newer reader; damaged ciphertext, when a bootstrap is there and does not verify; a wrong key, when the sources hold other vaults but not this one; missing objects, when no source holds a bootstrap of the vault.
- A source without a bootstrap still gives the records of the vault that it holds.

## Records

- A reader lists the records area of the vault in every source, and reads each object there with the size bound of a record.
- A copy that cannot be read, or that breaks the rules of its record kind, is a problem of that source and that object key. The reader goes on and uses a valid copy of the same record from another source.
- A reader classifies each record by its type. Copies with the same bytes in several sources are one record, which the reader opens once and keeps once.
- A reader opens a revision, a manifest, a key envelope, a checkpoint and a snapshot with the rules of its kind. A revision, a manifest or a key envelope that names another vault is a problem. A checkpoint or a snapshot that names another vault is ignored.
- A bootstrap or a [DataSegment](./DataSegment.md#data-segment) in the records area is a malformed record.
- An inventory or a sidecar in the records area is counted and ignored.
- A reader keeps a snapshot once for each digest.

## Report

- For each source the reader keeps its name, the digest of the bootstrap that it holds, the count of records that it read, the numbers of the revisions whose records it holds with their digests, and the reason when the source cannot be accessed.
- A problem names the kind of the failure, the source, the object key and the reason.

## Reload

- A reader that loads the sources again after an earlier load takes the records that it verified before, and verifies the same bytes no second time. The digest covers the exact bytes.

## Segments

- A reader fetches a [DataSegment](./DataSegment.md#data-segment) of a version from the sources in the order given, and uses the first copy whose length and digest are the ones that the [VersionManifest](./VersionManifest.md#version-manifest) names for that segment.
- A copy whose length or digest differs is damaged, with its source and the reason, also when it is larger than the largest segment object of the format. The reader goes on to the next source and counts the sources that lack the object.
- When no copy is the right one, the reader reports missing objects when no source holds the object, and damaged ciphertext when every copy is damaged.
