# Agent Guidance

What a coding agent that opens this repository must know before it edits any part of the drive.

The intent of this product lives in the Piton specification, the .pi files below spec, starting at spec/index.pi and [Drive](./.claude/reference/Drive.md#drive). Code follows the specification, never the reverse. When code and specification disagree, the specification is right, and a change of behaviour starts as a change of the specification, not of the code. [ArchiveFormat](./.claude/reference/archive/ArchiveFormat.md#archive-format) is the normative contract that every writer and every reader shares; read it before you touch anything that writes or reads stored records.

## Invariants

- The second reader, written in Go, shares no code with the Rust reader of [RecoveryReader](./.claude/reference/recovery/RecoveryReader.md#recovery-reader). Never import, generate from or port the Rust code into it. The rule is owned by [ReaderConformance.secondReader](./.claude/reference/recovery/ReaderConformance.md#second-reader).
- Every reader reads every format version that ever shipped, and no writer writes a private variant. The rule is owned by [ArchiveFormat.compatibility](./.claude/reference/archive/ArchiveFormat.md#compatibility).
- A valid but old catalog without a witness is never shown as current. It is a rollback for a client that saw a newer head, and only the latest visible verified revision for a new device or the reader. The rule is owned by [HistoryVerification](./.claude/reference/publication/HistoryVerification.md#history-verification).
- A pairing is never approved unless the owner types a fingerprint that matches the one the new device shows. The rule is owned by [DevicePairing](./.claude/reference/keys/DevicePairing.md#device-pairing).
- A derivative from a revoked worker is refused by the service and never shown by clients. The rule is owned by [ProcessingJobs](./.claude/reference/media/ProcessingJobs.md#processing-jobs).

## Proof

- A change of the archive format, a writer or a reader passes the writer, damage, name and hostile path fixtures of [ReaderConformance.fixtures](./.claude/reference/recovery/ReaderConformance.md#fixtures) in both the Rust and the Go reader. A new field or record kind adds its fixtures and its definition in the published format.
- A change of revocation, pairing or history verification keeps every outcome of [RevokedWorkerForgedPairingAndOldCatalogEachHaveAnOutcome](./.claude/reference/tests/ChallengeScenarios.md#revoked-worker-forged-pairing-and-old-catalog-each-have-an-outcome).
- The acceptance tests of the running product are [AcceptanceSuite](./.claude/reference/qualification/AcceptanceSuite.md#acceptance-suite).
- The rules stay in the declarations named here. Read them there rather than in this summary.
