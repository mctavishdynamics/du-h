# Client Core

## Description

The shared Rust library of all clients, built natively and to WebAssembly, that implements the format, history verification, catalog rules and the sealing of uploads once.

## Implements

- [ArchiveFormat](../archive/ArchiveFormat.md#archive-format) writing and reading.
- [HistoryVerification](../publication/HistoryVerification.md#history-verification).
- [CatalogMutation](../catalog/CatalogMutation.md#catalog-mutation) and name validation.
- The planning, sealing and manifest building of [UploadContract](../transfer/UploadContract.md#upload-contract). The desktop daemon has the scheduling, the journal and the download path of [DownloadContract](../transfer/DownloadContract.md#download-contract), as [TransferScheduling](../transfer/TransferScheduling.md#transfer-scheduling) states; the browser has its own page loop.

## Rules

- Behaviour that differs between native and browser builds is covered by shared conformance fixtures that both pass.
- Platform integrations stay outside it: file system, keystore, credentials, codecs and accessibility.
