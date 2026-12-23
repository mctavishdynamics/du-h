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
cargo build --release -p drive-daemon                 # drive
(cd desktop && cargo build --release)                 # drive-desktop, optional
install -Dm755 target/release/drive desktop/target/release/drive-desktop -t ~/.local/bin
install -Dm644 deploy/drive-daemon.service -t ~/.config/systemd/user
systemctl --user enable --now drive-daemon
drive sign-in --service https://<host>
```

Then open `drive-desktop`, or use `drive create-vault` and `drive pair`.
