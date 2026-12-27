# Service Configuration

## Description

The one file that configures a deployment of the service: where it listens, its database, its identity provider, its storage targets, its limits, the browser client that it delivers and where it tells the owner.

## File

- The operator writes one TOML file.
- A setting that the service does not know is an error, so that a misspelt setting never becomes a silent default.

## Settings

### Listen

The address that the service listens on, behind the TLS proxy.

### Database

The PostgreSQL connection string.

### Identity Provider

- The OpenID Connect provider that signs account sessions: its issuer, the audience of the access tokens of the desktop, the client identifier of the desktop when the deployment has one, and optionally the address of its signing keys, which replaces the one in its discovery document. [AccessControl](../trust/AccessControl.md#access-control) states how the service verifies a token with them.
- The owner account of the deployment, by its subject at the provider. Only that account creates vaults, and another account that asks for one is refused with accountDenied. [AccessControl](../trust/AccessControl.md#access-control) states who the owner is without this setting.

### Targets

- The storage targets of [StorageTargets](../storage/StorageTargets.md#storage-targets), in order. The first is the primary target of objects.
- Each target is a directory on the server with its root directory, or an S3-compatible bucket with its endpoint, region, bucket, an optional prefix, its credentials and optional separate credentials for deletions.
- A target is marked as a replica when it never counts as a recovery root of publication, as [Replication](../storage/Replication.md#replication) states.
- An S3-compatible target states whether its provider refuses a write to an existing key. Without that capability the adapter of [StorageAdapter](../protocol/StorageAdapter.md#storage-adapter) checks the key first.
- The bytes that a bucket may hold, for the alert before it is full.
- For a directory on the server, the bytes that permanent data, staging ciphertext and previews may each take, as [Placement](../storage/Placement.md#placement) describes.
- The state of a target, as [StorageTargets](../storage/StorageTargets.md#storage-targets) describes it.

### Converter

- The address of the converter of [ServerConversion](../media/ServerConversion.md#server-conversion), inside the network of the deployment. Without this setting the server converts nothing and offers nothing.

### Fetcher

- The address of the fetcher of a [RemoteDownload](../transfer/RemoteDownload.md#remote-download), inside the network of the deployment. Without this setting the server downloads nothing from the web and offers nothing.

### Placement

- Whether the objects are spread over the targets, and how many targets keep each object, as [Placement](../storage/Placement.md#placement) describes. Without these every target holds everything.

### Limits

- Settings that replace the starting defaults of the declarations that own them: the lifetime of a reservation, the grace of a paused upload and the transfer budget of the relay of [TransferDefaults](../transfer/TransferDefaults.md#transfer-defaults); the deletion grace and the abandoned staging period of [RetentionDefaults](../storage/RetentionDefaults.md#retention-defaults); the lifetime of a pairing request of [DevicePairing](../keys/DevicePairing.md#device-pairing); and the idle and absolute lifetimes of a web session of [AccessControl](../trust/AccessControl.md#access-control).
- The other settings are the bytes that one vault may store, together with the shared vaults of its owner, how far the time of a device signature may be from the arrival of its request, the pending pairing requests that one vault may hold, the lifetime of a job lease of [ProcessingJobs](../media/ProcessingJobs.md#processing-jobs), the share of a disk whose use alerts the owner, the free space of the first target below which new uploads stop, the time between two looks for abandoned staging, and how often the signing keys of the identity provider are asked for again.
- Without a value, the quota of a vault is 1099511627776 bytes, a signature time may differ from the arrival by 300 seconds, a vault holds 8 pending pairing requests, and a job lease lives 60 seconds.

### Web Client

- The browser client of [WebApp](../web/WebApp.md#web-app), when the service delivers it: the folder of the built assets, the public address of the deployment as a browser sees it, the client identifier of the service at the identity provider, the client secret of a confidential client when there is one, and the scopes that a sign-in asks for.
- The identity provider allows the callback of the service under the public address as a redirect.
- A deployment that delivers no browser client names no public address.

### Alerts

- Where the service tells the owner what needs attention, as [Observability](./Observability.md#observability) states: the address of the channel, and how long a problem must last before it becomes a message.
- Without a value, a problem must last 600 seconds before it becomes a message.
- Optionally the address that gets the sign of life, and whether the service tells of backups of the database that are switched off.
- The addresses are secrets. Without this setting the service sends no message.

### Accounts

- Whether the deployment takes several accounts. Without this setting it has one owner, as [AccessControl](../trust/AccessControl.md#access-control) states.
- The subjects of the accounts with the administrator role.
- The bytes that an account may store when its invitation says nothing, which are those of a vault without a value here, and other times for an invitation and a closure than [AccountLifecycle](../trust/AccountLifecycle.md#account-lifecycle) has.
- The secret that seals the credentials of the storages of customers, and whether these may be at private addresses, as [CustomerStorage](../storage/CustomerStorage.md#customer-storage) states.

## Secrets

- A secret is the content of a secret file that the configuration names, or a value written in the file itself for a development deployment. Whitespace around the content of a secret file does not count.
- The connection string of the database, the credentials and deletion credentials of the storage targets, the client secret of the web client, the addresses of the alerts and the key for the credentials of customers are secrets.

## Rules

- The service refuses to start when the configuration names no storage target, when the first target is marked as a replica, when two targets have the same identifier, or when a target names only one half of its deletion credentials, or when the placement asks for more copies than there are targets, or when a target takes a name that the service gives to the storage of a customer. It says what is wrong.
