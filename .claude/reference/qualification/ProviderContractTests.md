# Provider Contract Tests

## Description

The tests that qualify a provider for the targets of [StorageTargets](../storage/StorageTargets.md#storage-targets), run by the operator with a command of the service, in an isolated prefix and beside the running service.

## Checks

- Credentials and endpoint style, streamed lengths, content checksums, range behaviour, pagination, read-after-write, visibility after a timeout, error mapping, version identifiers, retention and exact deletion.

## Rules

- They run against local storage and against the real Hetzner service. An emulator never certifies a provider.
- They remove what they wrote, and touch nothing outside their prefix.
- Retention is read from the settings of the bucket, because trying it would leave an object that nobody can delete.
- They check that outbound requests carry only permitted metadata and ciphertext.
