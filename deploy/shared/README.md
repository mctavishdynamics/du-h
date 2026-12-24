# Beside other sites on one server

For a server where another proxy already has ports 80 and 443. It runs the drive,
PostgreSQL, its encrypted backups, and Pocket ID for sign-in with passkeys. The proxy
reaches the first and the last over a Docker network named `edge`.

The folder on the server holds `compose.yaml` and `restore.sh`, which updates replace,
and these, which stay yours:

- `.env`: `DRIVE_VERSION`, `ID_HOST` (the host name of Pocket ID), `EDGE_SUBNET` (the
  addresses of `edge`, from `docker network inspect edge`) and `BACKUP_RECIPIENT`.
- `service.toml`: as `../service.toml.example`, with the issuer `https://<ID_HOST>`, the
  audience `drive-desktop` and the owner's Pocket ID user as `owner_subject`.
- `secrets/`: `database-password`, `database-url`, `oidc-client-secret`, `pocket-id-key`.
  Keep a copy of `pocket-id-key`: Pocket ID cannot read its data without it.
  For S3 targets also `s3-access-key` and `s3-secret-key`, with
  `S3_ACCESS_KEY_FILE=./secrets/s3-access-key` and
  `S3_SECRET_KEY_FILE=./secrets/s3-secret-key` in `.env`. A second identity that only
  deletes comes the same way, as `S3_DELETE_ACCESS_KEY_FILE` and
  `S3_DELETE_SECRET_KEY_FILE`; [Copies](../README.md#copies) says what it is for.
- `Caddyfile`: the two sites for the proxy, with the limits that uploads need.

Pocket ID lets its first visitor become its administrator. Make that account, for example
through its API with `POCKET_ID_BOOTSTRAP_KEY` set for one start, before the proxy serves
its host name. The clients are `drive-web` (confidential, callback
`https://<host>/auth/callback`) and `drive-desktop` (public, `http://127.0.0.1/callback`).

## Update

On the computer with this repository, with everything committed:

```sh
cargo xtask deploy <server>:<folder>
```

It builds the images, sends them, starts them and waits until they are healthy. If they do
not become healthy, the server goes back to the version before.

## Backups and restore

`backup` is off, and shown as unhealthy, until `BACKUP_RECIPIENT` in `.env` is the public
half of a key made with `age-keygen`. Keep the private half with your recovery kit and
never on the server. `BACKUP_REMOTE`, such as `remote:bucket/database`, and
`BACKUP_RCLONE_CONFIG`, an rclone configuration file, send a copy to another place. The
volumes to copy to another place are `duh_backups` and
`duh_objects`, which hold only encrypted data, and `duh_id-data`.

```sh
ssh <server> <folder>/restore.sh - < drive-backup.key
```

The container restores each daily backup into a throwaway database and reads all of it; an
alert tells you when that fails or did not pass for two days. It cannot show that you still
have your key: `age-keygen -y drive-backup.key` must print the `BACKUP_RECIPIENT` of `.env`.

A login link when no passkey works, valid once for an hour:

```sh
docker exec duh-duh-id-1 /app/pocket-id one-time-access-token <user>
```

## Changing the main storage

The first `[[targets]]` in `service.toml` is the main storage; the others are copies of it.
The service compares every target with its records once a week and repairs what is missing
or damaged. To make a copy the main storage, stop the service, check that copy, and
continue only if it ends with `0 lost`:

```sh
docker compose stop duh-service
docker compose run --rm --no-deps duh-service check-target ID
```

Then put its table first in `service.toml`, without `replica = true`, and run
`docker compose up -d`. A target that you take out keeps its files.

## Alerts

The service can tell you when a storage target does not answer, stays behind, or holds
damaged objects. Put the address of an [ntfy](https://ntfy.sh) topic with a long random name
into a file, name the file in `.env` as `ALERTS_URL_FILE=./secrets/alerts-url`, and add this to
`service.toml`:

```toml
[alerts]
url = { file = "/run/secrets/alerts-url" }
```

Whoever knows the address can read the messages, so keep it secret; they name targets and
counts only. Send a test message with
`docker compose exec duh-service drive-service --config /etc/drive/service.toml test-alert`.
The service cannot report its own absence: watch the server and its backups from outside too.
