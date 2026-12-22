# Client Core

## Description

The shared Rust library of all clients, built natively and to WebAssembly, that implements the format, history verification, catalog rules and transfer rules once.

## Implements

- [ArchiveFormat](../archive/ArchiveFormat.md#archive-format) writing and reading.
- [HistoryVerification](../publication/HistoryVerification.md#history-verification).
- [CatalogMutation](../catalog/CatalogMutation.md#catalog-mutation) and name validation.
- The scheduling and reconciliation rules of [UploadContract](../transfer/UploadContract.md#upload-contract) and [DownloadContract](../transfer/DownloadContract.md#download-contract), with platform input and output supplied by each client.

## Rules

- Behaviour that differs between native and browser builds is covered by shared conformance fixtures that both pass.
- Platform integrations stay outside it: file system, keystore, credentials, codecs and accessibility.
