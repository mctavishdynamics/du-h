# Provider Contract Tests

## Description

The tests that qualify a provider for the targets of [StorageTargets](../storage/StorageTargets.md#storage-targets), run in an isolated prefix and outside the running service.

## Checks

- Credentials and endpoint style, streamed lengths, content checksums, range behaviour, pagination, read-after-write, visibility after a timeout, error mapping, version identifiers, retention and exact deletion.

## Rules

- They run against local storage and against the real Hetzner service. An emulator never certifies a provider.
- The direct route needs a provider that passed these tests.
- They check that outbound requests carry only permitted metadata and ciphertext.
