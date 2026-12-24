# Self-hosting the drive

The service stores ciphertext and coordinates clients. It never holds a key. The
protocol and the archive format have not had their external review: keep another
copy of files you cannot replace.

## Docker on Arch

```sh
sudo pacman -S --needed docker docker-compose docker-buildx
sudo systemctl enable --now docker.socket
sudo usermod -aG docker "$USER"      # then log in again
```

Members of the `docker` group have the power of root on the computer. Without the
last line, put `sudo` before the commands below. After a kernel update, reboot first:
Docker needs modules that the old running kernel can no longer load.

A firewall that forwards nothing keeps containers off the internet, and a real
installation needs it for the sign-in provider and storage. With nftables, allow it in
the `forward` chain; this opens nothing to the outside:

```
ct state {established, related} accept
iifname "docker0" accept
iifname "br-*" accept
```

## Try it on this computer

```sh
deploy/try.sh          # http://localhost:8088, owner@example.org / password
deploy/try.sh down     # stop it; `down -v` also deletes its data
```

It brings a sign-in provider of its own (Dex) and is reachable from this computer
only. When this computer is a server, open a tunnel from your own computer and then
use the same address there:

```sh
ssh -L 8088:127.0.0.1:8088 -L 5556:127.0.0.1:5556 <server>
```

## The service

You need a host name, an OpenID Connect provider, and Docker with Compose.

1. At the provider, register two clients:
   - **web**: confidential, redirect `https://<host>/auth/callback`.
   - **desktop**: public, PKCE, redirect `http://127.0.0.1` with any port, scope
     `offline_access`. Its access tokens are JWTs with the audience of the service.
2. Prepare the files, then change what the script names:

   ```sh
   deploy/setup.sh drive.example.org
   docker compose -f deploy/compose.yaml up -d --build
   ```

   With a provider whose access tokens are not JWTs for the service, such as Dex, set
   `audience` to the identifier of the desktop client: the desktop then uses its
   identity token.
3. `https://<host>/healthz` shows the database and each storage target.

The browser client is at `https://<host>/`.

## Copies

One disk is one copy. Add an S3 target with `replica = true` in `service.toml`, and
give the desktop a read path of its own (`drive access add`). Only the desktop's own
check makes a file count as independently recoverable.

The service deletes from an S3 target only what a signed deletion plan names after its
grace, what an upload left behind, a dropped preview, and a damaged or purged copy that
its own check finds. Where the provider offers restricted identities, make a second one
that may delete objects of this bucket and do nothing else, and take the right to delete
from the first:

```toml
access_key = { file = "/run/secrets/s3-access-key" }                 # read, write, list
secret_key = { file = "/run/secrets/s3-secret-key" }
delete_access_key = { file = "/run/secrets/s3-delete-access-key" }   # delete only
delete_secret_key = { file = "/run/secrets/s3-delete-secret-key" }
```

Name the secret files in `compose.yaml` like the others. Without the second identity the
ordinary keys delete too, and the service says so in its log when it starts.

PostgreSQL is an index. Losing it never loses content: with the recovery kit and the
objects, `drive-recover` restores every version. The image holds the reader too:

```sh
docker run --rm --network none --user "$(id -u):$(id -g)" -v drive_objects:/objects:ro -v "$PWD":/work --entrypoint drive-recover \
  drive-service restore --key-file /work/kit.txt --source /objects --output /work/restored
```

## Backups of the database

The database holds accounts, devices waiting to join, quotas and jobs. The `backup`
container saves it every day and its log every five minutes, encrypted for a key that
does not belong on the server. Make the key on your own computer (`sudo pacman -S age`)
and keep it with your recovery kit:

```sh
age-keygen -o drive-backup.key        # prints the public key, age1...
```

Put the public key into `deploy/.env` on the server and start again:

```sh
BACKUP_RECIPIENT=age1...
BACKUP_REMOTE=bucket:my-backups/drive             # optional but advised, see below
BACKUP_RCLONE_CONFIG=/home/me/drive-rclone.conf   # its account, readable by the container
```

Without `BACKUP_REMOTE` the backups are on the disk of the database, which helps after a
mistake and not after a lost disk. `rclone config` writes the account file, for example
for an S3 bucket. `docker compose -f deploy/compose.yaml ps` shows `unhealthy` when
backups are off or stopped working.

After each daily backup the container restores it by itself into a throwaway database,
from the second place where there is one, and reads all of it. With `[alerts]` in
`service.toml` you get a message when that fails, or when no such test passed for two days:

```sh
docker compose -f deploy/compose.yaml logs backup | grep "restore test"
```

The test uses a key of its own, which exists only in memory while it runs. It cannot show
that you still have yours. Try your key now and then; this changes nothing on the server:

```sh
age-keygen -y drive-backup.key        # must print the BACKUP_RECIPIENT of deploy/.env
```

To restore everything, or the state at a time, run one of these on your own computer. The
key passes through and is never stored on the server:

```sh
ssh <server> <folder>/deploy/restore.sh - < drive-backup.key
ssh <server> "<folder>/deploy/restore.sh - '2027-01-31 14:00:00+00'" < drive-backup.key
```

The replaced database is kept in the volume `before-restore`. When the service starts it
first takes in every revision that storage holds beyond the backup, so no file and no
change that clients saw is lost, whatever the age of the backup. On a new server, bring
`deploy/.env`, `deploy/service.toml` and `deploy/secrets` too: they are not in the backup.
`deploy/backup/test.sh` tries all of this on a throwaway database.

## A computer

```sh
cargo xtask install-desktop
drive sign-in --service https://<host>
```

The first command builds the drive and installs it for the current user: `drive` and
`drive-desktop` in `~/.local/bin`, an entry in the menu, and the daemon as a systemd user
service. To update, run `git pull` and the same command again. It restarts the daemon,
which then resumes its transfers.

Then open `drive-desktop`, or use `drive create-vault` and `drive pair`.
