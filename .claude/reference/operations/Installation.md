# Installation

## Description

How the service is installed and configured for self-hosting, and the privileges each part runs with.

## Profile

- Docker Compose runs the service, PostgreSQL and Caddy, with separate data volumes for the database, its socket, the server-local storage, the database log as it arrives, the encrypted backups, the database that a restore replaced, and the data of the proxy. The segments of an unfinished upload and the derivatives lie on the storage targets, and the service writes nowhere else.
- The same file runs a container for the encrypted backups of the database, and one for a restore that the operator starts.
- The image of the service holds the service, the browser client and the reader of [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader).
- PostgreSQL is reachable by the service alone. The backup container reaches it through a socket volume, and reaches its second place over a network of its own.
- Caddy terminates TLS, streams request and response bodies with timeouts suited to large transfers, and bounds request buffering.
- Health checks cover the service, the database and each storage target. The service answers a health request that reports the database and each target, and answers that it is unavailable when one of them fails.

## Configuration

- One configuration file of the service has the settings of [ServiceConfiguration](./ServiceConfiguration.md#service-configuration). The environment file of the deployment names the destination of the database backups, their public key and their second place.
- No part of the service needs a client's or worker's keys to start, and its image holds none.
- A setup program writes the files of a deployment from a host name and the public key of the backups, with a new database password. It never replaces a file that exists, and it refuses a private key of the backups.

## Commands

- The same program runs the service and two operator commands, each with the same configuration file. One checks a single storage target. The other sends the test message of [Observability](./Observability.md#observability).

## Least Privilege

- The service holds only the storage credentials its tasks need. Separate deletion credentials of an S3 target are used only for deletions. [GarbageCollection.execution](../storage/GarbageCollection.md#execution) states where they are required and what holds without them.
- The service runs as an unprivileged user with a read-only root file system. The containers of the service and of its backups drop every capability and refuse privilege escalation, and secrets reach them as files.
- Database backup keys are kept apart from application secrets.
- The service refuses to start when it cannot reconcile its database with the records in storage. While it runs, it halts the cleanup of a vault as [GarbageCollection.execution](../storage/GarbageCollection.md#execution) states, with the reason in the list of plans, and refuses a request whose target or reservation is not there. It does not stop all writes of its own accord.

## Try It

- A deployment for trying the drive on one computer runs the same parts with a sign-in provider of its own that holds one account, and publishes its address on the loopback interface alone.
- It has its own project, volumes and secrets, apart from a drive that is installed on the same computer, and it says that what is kept there may be lost.

## Beside Another Proxy

- The drive can stand on a server whose proxy already holds ports 80 and 443. Nothing of the drive publishes a port, the proxy of the server reaches it over a shared Docker network, and a sign-in provider on the same server holds the accounts.
- A copy of the volumes that a tool of the operator makes takes the encrypted volumes and the identity volume of the sign-in provider, and never the live database, whose copies are the backups of [DatabaseOperations](./DatabaseOperations.md#database-operations). The provider is stopped while its volume is copied.
