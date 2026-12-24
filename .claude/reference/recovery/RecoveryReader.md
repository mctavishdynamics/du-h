# Recovery Reader

## Description

The open-source standalone program that discovers, authenticates, lists, verifies and restores a vault from raw objects and one recovery kit, with every application service gone.

## Working Name

drive-recover

## Inputs

- One applicable [RecoveryKit](../keys/RecoveryKit.md#recovery-kit), given as a file path.
- Read access to the surviving storage: an S3 endpoint with bucket or prefix and read-only credentials from a local AWS-compatible credential profile, or a local directory holding a copy. Several sources can be given at once.
- Optionally, a saved head checkpoint.

## Depends On

Only [ArchiveFormat](../archive/ArchiveFormat.md#archive-format) and [HistoryVerification](../publication/HistoryVerification.md#history-verification). It needs no service, login, account, token, database dump, license check, telemetry, key broker or application endpoint, and makes no network request other than reads from the given storage.

## Sources

- A replica that is damaged never stops a reader while another source holds a good copy. This includes the bootstrap object.
- When no source holds a good bootstrap object, the copy in the kit stands in for it, and the loss is reported.
- Records are read from S3 with several requests at a time, and the segments of a file a few ahead. The findings and their order stay those of one read after another.
- Reads from S3 are tried again through outages, cut downloads and overload, with growing waits up to one minute, for ten minutes in total unless the owner chose another time. Each wait is shown. A refused credential or a missing object is not tried again.

## Commands

[ReaderCommands](./ReaderCommands.md#reader-commands)

## Outcomes

[ReaderOutcomes](./ReaderOutcomes.md#reader-outcomes)

## Writing

[RestoreWriting](./RestoreWriting.md#restore-writing)

## Conformance

[ReaderConformance](./ReaderConformance.md#reader-conformance)

## Technology

```
language: Rust
distribution: A standalone binary per platform, with documented source, checksums and build instructions, also offered as an offline bundle. The bundle holds both readers, their source, the format document, a guide for a person without other knowledge of the drive, and a sample vault. The service offers it at a fixed address, and the installation of the desktop installs the readers.
```

## Rules

- It never writes to the archive.
- Key material is never accepted as command-line text or an environment variable, only as a file path.
- With a complete archive, the kit and read access are sufficient to restore every readable retained version. An unavailable object cannot be rebuilt from its digest; the reader reports it.
- It verifies history from the kit's trust anchor and reports the latest visible verified revision; it claims freshness only with a checkpoint that meets the witness threshold.
