# Beside other sites on one server

For a server where another proxy already has ports 80 and 443. It runs the drive,
PostgreSQL, its encrypted backups, and Pocket ID for sign-in with passkeys. The proxy
reaches the first and the last over a Docker network named `edge`.

The folder on the server holds `compose.yaml`, `restore.sh` and `upgrade-database.sh`, which
updates replace, and these, which stay yours:

- `.env`: `DRIVE_VERSION`, `ID_HOST` (the host name of Pocket ID), `EDGE_SUBNET` (the
  addresses of `edge`, from `docker network inspect edge`; with a wrong one, Pocket ID takes the
  proxy for the visitor) and `BACKUP_RECIPIENT`.
  Optional: `SERVICE_MEMORY` (1536m), `BACKUP_MEMORY` (768m) and `ID_MEMORY` (256m), the most
  memory that each container may use.
- `service.toml`: as `../service.toml.example`, with the issuer `https://<ID_HOST>`, the
  audience `drive-desktop` and the owner's Pocket ID user as `owner_subject`.
- `secrets/`: `database-password`, `database-url`, `oidc-client-secret`, `pocket-id-key`.
  Keep a copy of `pocket-id-key`: Pocket ID cannot read its data without it.
  For S3 targets also `s3-access-key` and `s3-secret-key`, with
  `S3_ACCESS_KEY_FILE=./secrets/s3-access-key` and
  `S3_SECRET_KEY_FILE=./secrets/s3-secret-key` in `.env`. A second identity that only
  deletes comes the same way, as `S3_DELETE_ACCESS_KEY_FILE` and
  `S3_DELETE_SECRET_KEY_FILE`; [Copies](../README.md#copies) says what it is for.
- `Caddyfile`: the two sites for the proxy, with the limits that uploads need and without
  sign-in values in its log. It takes the host names from `DRIVE_HOST` and `ID_HOST` in the
  environment of the proxy; without them, write the names into its copy.

## First installation

If you had a drive and its server is gone, go to [The server is lost](#the-server-is-lost) instead.
Copy two files into a new folder on the server and run the first one there. It makes the network,
`.env`, `service.toml` and the secrets, replaces nothing that exists, and prints what remains:

```sh
ssh <server> mkdir -p <folder>
scp deploy/setup.sh deploy/service.toml.example <server>:<folder>/
ssh <server> <folder>/setup.sh --shared <drive host> <sign-in host> age1...
```

Until the first start, `.env` has `DRIVE_VERSION=none`. If that start fails, `cargo xtask deploy`
stops everything and shows why; there is no version before to go back to. Correct it and deploy
again.

`setup.sh --sign-in <user name> <mail address>` then makes you the administrator of Pocket ID and
the owner of the drive, and makes the clients `drive-web` (confidential, callback
`https://<host>/auth/callback`) and `drive-desktop` (public, `http://127.0.0.1/callback`). Do this
before the proxy serves the host name of Pocket ID, which lets its first visitor become its
administrator.

## Update

On the computer with this repository, with everything committed:

```sh
cargo xtask deploy <server>:<folder>
```

The server pulls the images of the commit from `ghcr.io/mctavishdynamics`, starts them and waits
until they are healthy. GitHub publishes them for each push to `main` when all checks passed. For a
commit without them the command builds them, tries them on this computer with a vault and an update
from the version before, and sends them; `--build` does that in any case, `cargo xtask test-deploy`
does only the trial, and `--skip-test` leaves it out in an emergency. If they do not become healthy, the server goes back to the version before, and the
command says which one runs. At the end the service itself names the commit that it was built
from. One update runs at a time. When your connection ends, the update goes
on by itself, and `.update.log` in the folder of the server has its end. It also warns when the database has no good backup.

Without this repository, on the server itself:

```sh
cd <folder>
sed -i 's/^DRIVE_VERSION=.*/DRIVE_VERSION=<commit or version>/' .env
docker compose pull && docker compose up -d --wait
```

That is plain Docker Compose. It does not go back by itself, does not ask about the database first,
and keeps the `compose.yaml` that is there. `DRIVE_VERSION=latest` takes the newest one each time.

An update that changes the database so that the version before cannot use it stops before it
changes anything. With `--no-way-back` it goes on, and prints the time to give to `restore.sh`
if you want to return.

PostgreSQL and Pocket ID run in the versions that `compose.yaml` names by their content, and the
proxy of your server is yours to update. `cargo xtask update-images` looks for newer ones, at least
once a month: try them as it says, commit, and deploy. The deploy command reminds you.

PostgreSQL takes its next major version only when you say so, about once in some years. An update
that brings one stops before it changes anything, until you add `--upgrade-database`. Then the
drive is away while the database is copied into a new volume and every table is compared. The disk
needs room for a second database. The old volume stays, and an update that fails returns to it.
Backups start at a new second place, as [the other guide](../README.md#the-next-version-of-postgresql)
says.

## Convert videos on the server

[The other guide](../README.md#convert-videos-on-the-server) says what this is, what the server can
then read, and how much processor it needs. It is off until you switch it on, and only after an update
to a version that knows it: a version before refuses to start with the new table in `service.toml`.
In the folder on the server:

```sh
echo 'COMPOSE_PROFILES=convert' >>.env
printf '\n[converter]\nurl = "http://duh-converter:8090"\n' >>service.toml
docker compose up -d --wait --force-recreate duh-service duh-converter
```

From then on an update brings the image of the converter too. Before you go back to a version that
does not know it, take both out again, and run `docker compose rm -sf duh-converter`.

## Download links on the server

[The other guide](../README.md#download-links-on-the-server) says what this is and what the server can
then read. It is off until you switch it on, and only after an update to a version that knows it.
In the folder on the server, add `fetch` to `COMPOSE_PROFILES` in `.env`, with a comma behind another
one, such as `COMPOSE_PROFILES=convert,fetch`. Then:

```sh
printf '\n[fetcher]\nurl = "http://duh-fetcher:8091"\n' >>service.toml
docker compose up -d --wait --force-recreate duh-service duh-fetcher
```

Before you go back to a version that does not know it, take both out again, and run
`docker compose rm -sf duh-fetcher`.

## Backups and restore

`backup` is off, and shown as unhealthy, until `BACKUP_RECIPIENT` in `.env` is the public
half of a key made with `age-keygen`. Keep the private half with your recovery kit and
never on the server. `BACKUP_REMOTE`, such as `remote:bucket/database`, and
`BACKUP_RCLONE_CONFIG`, an rclone configuration file, send a copy to another place. Without
them, copy the volumes `duh_backups`, `duh_id-backups` and `duh_objects` elsewhere; they hold
only encrypted data.

`id-backup` does the same for Pocket ID once a day: users, passkeys, clients and its keys, but
not `secrets/pocket-id-key`, without which they cannot be read. It is off with the same
setting and unhealthy until Pocket ID has a user. `restore.sh --id - < drive-backup.key` puts
them back and keeps the replaced data in the volume, in a folder `before-<time>`.

```sh
ssh <server> <folder>/restore.sh - < drive-backup.key
```

It says which backup it takes and checks your key before it stops anything. If the restore
fails before it changed the database, the drive runs on. If it fails later, it prints the
command that brings the database from before back.

Each restore keeps the database that it replaced, unencrypted, in the volume `duh_before-restore`.
`restore.sh --undo` puts the last one back, `--kept` lists them, and `--forget` deletes them, with
the backups in `other-<time>` folders. A restore without room for the copy stops nothing.

With `BACKUP_REMOTE` the copy there counts. If the server has the backups of another
database, as after a start with an empty one, they are kept in the volume `duh_backups` in a
folder `other-<time>`, which you can delete later. To restore from the server alone:

```sh
ssh <server> "BACKUP_REMOTE= <folder>/restore.sh -" < drive-backup.key
```

The container restores each daily backup into a throwaway database and reads all of it; an
alert tells you when that fails or did not pass for two days. It cannot show that you still
have your key: `age-keygen -y drive-backup.key` must print the `BACKUP_RECIPIENT` of `.env`.

A login link when no passkey works, valid once for an hour:

```sh
docker exec duh-duh-id-1 /app/pocket-id one-time-access-token <user>
```

## The server is lost

You need your recovery kit, the private half of the backup key, `.env`, `service.toml`,
`secrets/` with the same `pocket-id-key`, and the copy at `BACKUP_REMOTE`. If something of this is gone, or you only want your files, stop here: with
the kit and any copy of the objects, `drive-recover` restores them without a server, as
`../README.md` shows.

Do this in order. **Start nothing before step 5**: `docker compose up` would make a new, empty
database. That does not damage the copy, but it gives you nothing.

1. On the new server, install Docker with Compose and make the network of the proxy:

   ```sh
   docker network create edge
   docker network inspect edge --format '{{(index .IPAM.Config 0).Subnet}}'
   ```

2. Make the folder and bring `.env`, `service.toml`, `secrets/` and the rclone file that
   `.env` names. Put the subnet of step 1 into `.env` as `EDGE_SUBNET`. Check that
   `BACKUP_REMOTE` is the place of the old server.
3. Bring the images and files. This starts nothing:

   ```sh
   cargo xtask deploy --prepare <server>:<folder>
   ```

4. Put the data of Pocket ID back, with its users, passkeys and clients:

   ```sh
   ssh <server> <folder>/restore.sh --id - < drive-backup.key
   ```

5. If the first `[[targets]]` in `service.toml` was the disk of the old server, its objects
   are gone. Make the copy the main storage before the service starts: put the table of the S3
   copy first, without `replica = true`. Keep the table of the disk after it, with
   `replica = true`; the service fills it again.
6. Restore the database. This also starts the drive:

   ```sh
   ssh <server> <folder>/restore.sh - < drive-backup.key
   ```

   It must say that the backup comes from `BACKUP_REMOTE`, with the date that you expect. The
   first start after a restore takes the copy as the main storage by itself. If you changed the
   order of the targets only later, the service refuses to start and names `accept-new-primary`:
   see [Changing the main storage](#changing-the-main-storage).
7. Check what the new main storage holds. It must end with `0 lost`:

   ```sh
   docker compose stop duh-service
   docker compose run --rm --no-deps duh-service check-target ID
   docker compose up -d
   ```

8. Join the proxy to `edge`, give it the sites of `Caddyfile`, and point the host names to
   the new server.
9. Sign in and open a file. `docker compose ps` shows every service as healthy after a few
   minutes, also `backup`.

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

The service does not start with another main storage that was not checked. When the former one
is destroyed and the server still runs, accept the copy as it is, and check it afterwards:

```sh
docker compose run --rm --no-deps duh-service accept-new-primary ID
```

## Pocket ID is lost

A vault belongs to an account: the issuer, which is the address of Pocket ID, and the subject
of the user there. Without its backup, set Pocket ID up again, create a user, and put the new
subject into `service.toml` as `owner_subject`. The same helps when the address of Pocket ID
changes. Then move the vaults. The database and the files stay as they are:

```sh
docker compose stop duh-service
docker compose run --rm --no-deps duh-service move-account \
  --from 'https://<old address>|<old subject>' --to 'https://<new address>|<new subject>'
docker compose up -d
```

With a wrong `--from`, the command names the accounts that have vaults.

## The database and its backups are lost

The files and their signed history are in the storage. Start the service once with an empty
database: its log names each vault that it does not know. Take it in for your account. Your
devices then work as before:

```sh
docker compose stop duh-service
docker compose run --rm --no-deps duh-service adopt-vault VAULT --account SUBJECT
docker compose up -d
```

Add `--shared` for a vault that is a shared folder. The list of its people was in the lost
database: remove each person there and invite them again.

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

The service cannot report its own absence, so let somebody else listen for it. At
[healthchecks.io](https://healthchecks.io) or another service of that kind, make a check with a
period of five minutes and a grace time of ten, and let it write to you. Put the address of the
check into `secrets/heartbeat-url`, set `HEARTBEAT_URL_FILE=./secrets/heartbeat-url` in `.env`, and
add this line below `url`:

```toml
heartbeat_url = { file = "/run/secrets/heartbeat-url" }
```

The service asks for that address every five minutes while the database takes changes and the main
storage answers. When the server, Docker, the database or that storage stops, the check gets no
more signs and tells you. `test-alert` gives a first sign too. The address says nothing about the
drive, and whoever knows it can only hide a silence.
