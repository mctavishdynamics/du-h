# Installation

## Description

How the service is installed and configured for self-hosting, and the privileges each part runs with.

## Profile

- Docker Compose runs the service, PostgreSQL and Caddy, with separate data volumes for the database, its socket, the server-local storage, the database log as it arrives, the encrypted backups, the database that a restore replaced, and the data of the proxy. The segments of an unfinished upload and the derivatives lie on the storage targets.
- The same file runs a container for the encrypted backups of the database, and one for a restore that the operator starts.
- The image of the service holds the service, the browser client and the reader of [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader).
- The backup container reaches PostgreSQL through a socket volume.
- Caddy terminates TLS, streams request and response bodies with timeouts suited to large transfers, and bounds request buffering.
- Readiness covers the process and its database, and nothing else, so that a storage that is away never keeps the drive from starting or an update from staying.
- The health of the deployment also names each storage target. It fails for the database and for the storage that publication needs. A copy that is away is named without failing it.

## Configuration

- One configuration file of the service has the settings of [ServiceConfiguration](./ServiceConfiguration.md#service-configuration). The environment file of the deployment names the destination of the database backups, their public key and their second place. Secrets come from separate secret files.
- No part of the service needs a client's or worker's keys to start, and its image holds none.
- A setup program writes the files of a deployment from a host name and the public key of the backups, with a new database password. It never replaces a file that exists, and it refuses a private key of the backups.

## Commands

- The same program runs the service and the commands of the operator, such as the check of one storage target, the test message of [Observability](./Observability.md#observability), the adoption of a vault from storage and the question for the version of the schema.
- The commands of [Tasks](./Tasks.md#tasks) build, install and update the drive from its source.

## Least Privilege

- The service holds only the storage credentials its tasks need. Separate deletion credentials of an S3 target are used only for deletions. [GarbageCollection.execution](../storage/GarbageCollection.md#execution) states what holds without them.
- The service runs as an unprivileged user with a read-only root file system. The containers of the service and of its backups refuse privilege escalation, and secrets reach them as files.
- Database backup keys are kept apart from application secrets.
- The service refuses to start when it cannot read its database or its configuration. A vault whose history in storage is damaged or forks takes no change until it is repaired, and the others work as usual. The cleanup of a vault halts as [GarbageCollection.execution](../storage/GarbageCollection.md#execution) states, with the reason in the list of plans.

## Try It

- A deployment for trying the drive on one computer runs the same parts with a sign-in provider of its own, and publishes its address on the loopback interface alone.
- It has its own project, volumes and secrets, apart from a drive that is installed on the same computer, and it says that what is kept there may be lost.

## Beside Another Proxy

- The drive can stand on a server whose proxy already holds ports 80 and 443. Nothing of the drive publishes a port, the proxy of the server reaches it over a shared Docker network, and a sign-in provider on the same server holds the accounts, whose copies [DatabaseOperations](./DatabaseOperations.md#database-operations) describes.
