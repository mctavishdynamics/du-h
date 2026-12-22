# Installation

## Description

How the service is installed and configured for self-hosting, and the privileges each part runs with.

## Profile

- Docker Compose runs the service, PostgreSQL and Caddy, with separate data volumes for the database, server-local storage, staging and caches.
- Caddy terminates TLS, streams request and response bodies with timeouts suited to large transfers, and bounds request buffering.
- Health checks cover the service, the database and each storage target.

## Configuration

- One configuration file with the public address, the identity provider, the storage targets of [StorageTargets](../storage/StorageTargets.md#storage-targets), quotas and the backup destinations. Secrets come from separate secret files.
- No part of the service needs a client's or worker's keys to start.

## Least Privilege

- The service holds only the storage credentials its tasks need. The deletion identity is separate and used only by plan execution.
- Database backup keys are kept apart from application secrets.
- The service disables live writes and cleanup when required metadata is inconsistent, and says why in the owner console.
