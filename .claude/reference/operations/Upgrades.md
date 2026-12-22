# Upgrades

## Description

How the service, clients and reader change versions without breaking old archives, old kits or clients in the field.

## Rules

- Every release of every reader reads every shipped version of [ArchiveFormat](../archive/ArchiveFormat.md#archive-format).
- A recovery kit made by any release opens archives written by every later release for the epochs it covers.
- Protocol versions follow [ProtocolConventions](../protocol/ProtocolConventions.md#protocol-conventions); an outdated client is told to update and loses no queued work.
- A format change is announced by a signed revision before any record of the new version is written.
- Release notes list changes to the observable metadata.
