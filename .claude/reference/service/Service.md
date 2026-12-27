# Service

## Description

The one deployable application that manages ciphertext, quotas, authorization and coordination for clients. It never holds a key that decrypts content, names or previews. The converter of [ServerConversion](../media/ServerConversion.md#server-conversion) and the fetcher of a [RemoteDownload](../transfer/RemoteDownload.md#remote-download) are programs apart from it.

## Technology

```
language: Rust
runtime: Tokio
http: Axum
database: PostgreSQL
storage: Apache object_store
proxy: Caddy
packaging: Docker Compose
```

## Provides

- [CatalogProtocol](../protocol/CatalogProtocol.md#catalog-protocol), [TransferProtocol](../protocol/TransferProtocol.md#transfer-protocol), [DeviceProtocol](../protocol/DeviceProtocol.md#device-protocol), [JobProtocol](../protocol/JobProtocol.md#job-protocol), [ConversionProtocol](../protocol/ConversionProtocol.md#conversion-protocol) and [FetchProtocol](../protocol/FetchProtocol.md#fetch-protocol), authenticated as [AccessControl](../trust/AccessControl.md#access-control) describes.

## Responsibilities

- [Publication](../publication/Publication.md#publication) and its export jobs.
- Relay of ciphertext and receipts through [StorageAdapter](../protocol/StorageAdapter.md#storage-adapter).
- [Replication](../storage/Replication.md#replication) and execution of [GarbageCollection](../storage/GarbageCollection.md#garbage-collection) plans.
- Background work in the same process at first.

## Lifecycle

- A termination request ends the service cleanly. It takes no new request, gives the requests in flight a few seconds to end, and exits.

## Operations

- [Installation](../operations/Installation.md#installation), [Observability](../operations/Observability.md#observability) and [DatabaseOperations](../operations/DatabaseOperations.md#database-operations), with the tables of [ServiceSchema](./ServiceSchema.md#service-schema).
