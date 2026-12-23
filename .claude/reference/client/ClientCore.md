# Client Core

## Description

The shared Rust library of all clients, built natively and to WebAssembly, that implements the format, history verification, catalog rules and transfer rules once.

## Implements

- [ArchiveFormat](../archive/ArchiveFormat.md#archive-format) writing and reading.
- [HistoryVerification](../publication/HistoryVerification.md#history-verification).
- [CatalogMutation](../catalog/CatalogMutation.md#catalog-mutation) and name validation.
- The scheduling and reconciliation rules of [UploadContract](../transfer/UploadContract.md#upload-contract) and [DownloadContract](../transfer/DownloadContract.md#download-contract), with platform input and output supplied by each client.

## Rules

- A change is checked against the catalog that it is signed on, again after each other revision that arrives first. An operation that replay would skip is refused with the reason and never signed, so a client never answers done for a change without effect.
- A new item or a moved one needs a destination folder that is in the vault and not in the trash. Otherwise the client says missing destination. A finished upload then keeps its stored segments and takes another folder without sending them again.
- Behaviour that differs between native and browser builds is covered by shared conformance fixtures that both pass.
- Platform integrations stay outside it: file system, keystore, credentials, codecs and accessibility.
