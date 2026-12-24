# Reader Conformance

## Description

What makes recovery independent of this product's own code: a published format, a second reader written independently, and fixtures that every reader passes.

## Publication

- The complete [ArchiveFormat](../archive/ArchiveFormat.md#archive-format) is published: layout, field definitions, discovery, empty files, key and signing records, revision rules, version negotiation, error handling and fixtures.
- An offline distribution keeps the reader binaries, their checksums, build instructions, the format document and sample archives.

## Second Reader

- A second minimal reader is maintained as an independent implementation. It lists, verifies and restores current and retained versions; it need not resume or map names beyond the basic rules.
- It is written in Go, using the Go reference age implementation if age is selected, so that it shares no code with the Rust reader.

## Fixtures

- The corpus of [FixtureCorpus](./FixtureCorpus.md#fixture-corpus) holds archives written by the native and the browser writer, and every reader reads each of them.
- Damage fixtures: a changed byte, a truncated segment, reordered and substituted segments, a missing object, and a damaged copy beside a good copy in another source.
- History fixtures: a missing revision, a replayed old head with and without a saved checkpoint, a root that lags another, a fork, a fork that the owner selects, a fork that an owner continuation abandons, a continuation by a device that may contribute but not manage, a tampered signed name, a revision signed by a device without a grant, a grant signed by another key, a record of a newer format version, a storage root that a device without manage adds, and an access epoch that a later one ended.
- Fixtures of three access epochs that one kit opens, of the trash with hostile names, and of the catalog export in one form.
- Name fixtures of the vault name rules.
- Snapshot fixtures: a snapshot of the head and of an older revision that match the replay, one whose image differs from the replay, and one signed by a device without manage.
- Kit fixtures: a kit of another vault, a foreign kit at a fork, a mistyped kit, a protected kit, and the wrong passphrase of that kit.
- Hostile path fixtures: traversal, absolute names and symbolic link escapes.
- Known-answer fixtures of the encoding, of one bootstrap record and of the bytes that a signature covers.
- One manifest of cases that every reader runs with the same arguments; a reader that has a command line gives them the same command names.

## Level

The language of the second reader is an author default.
