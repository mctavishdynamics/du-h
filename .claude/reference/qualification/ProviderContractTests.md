# Provider Contract Tests

## Description

The tests that produce the capability report of each target of [StorageTargets](../storage/StorageTargets.md#storage-targets), run in an isolated prefix.

## Checks

- Credentials and endpoint style, streamed lengths, content checksums, range behaviour, pagination, read-after-write, visibility after a timeout, error mapping, version identifiers, retention and exact deletion.

## Rules

- They run against local storage and against the real Hetzner service. An emulator never certifies a provider.
- Optional direct transfers are enabled only by capability flags from these tests.
- They check that outbound requests carry only permitted metadata and ciphertext.
