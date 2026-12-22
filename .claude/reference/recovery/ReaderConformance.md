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

- Archives written by native and browser writers, read by every reader.
- Damage fixtures: a changed byte, a truncated segment, reordered and substituted segments, a missing object, a missing revision, a replayed old head, a fork and a tampered signed name.
- Name fixtures of the vault name rules.
- Hostile path fixtures: traversal, absolute names and symbolic link escapes.

## Level

The language of the second reader is an author default.
