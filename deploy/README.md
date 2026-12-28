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
   On a small server, set `SERVICE_MEMORY` (1536m), `BACKUP_MEMORY` (768m) or
   `CADDY_MEMORY` (256m) in `deploy/.env`, and `transfer_budget_bytes` in `service.toml` to at
   most a quarter of the memory.
3. `https://<host>/healthz` says whether the database, the storage and the copies are well.

The browser client is at `https://<host>/`.

To update, also PostgreSQL and Caddy, run `git pull` and the same command again. The Compose file
names their images by their content; `cargo xtask update-images` looks for newer ones.

## Copies

One disk is one copy. Add an S3 target with `replica = true` in `service.toml`, and
give the desktop a read path of its own (`drive access add`). Only the desktop's own
check makes a file count as independently recoverable.

By default every target holds everything: any one of them restores the vault with the kit.
When one disk or bucket is too small for that, the objects can be spread:

```toml
[placement]
spread = true
copies = 2      # how many targets keep each object
```

New versions then go to the first target until it reaches its warning
(`disk_alert_percent` of the disk or of `capacity_bytes`), and after that to the next
one with room; a version that fits nowhere whole is split. **No target alone restores a
vault any more**: the owner needs the kit and every target that holds a part, so tell them.
The service does not start without a target that has the only copy of something, so do
not take one out of the configuration to save space. When a target is lost for good, run
`drive-service accept-lost-target <id>` with the service stopped; it then makes new copies
of what the others have. Remove `[placement]` to go back; the service copies everything to
every target again, and says which are not complete yet. An older version of the service
does not start any more once objects were spread.

On a disk of the server `data_bytes`, `staging_bytes` and `cache_bytes` give files,
unfinished uploads and previews a room each, so that a large upload or many previews never
take the last room of the files. `service.toml.example` shows them.

`drive-service qualify-target <id>` tests what the provider of a target can do: whether
broken uploads leave nothing, whether ranges, lists and deletions are exact, and whether it
refuses a write to an existing key. It works beside the running service, in the folder
`contract-test` next to `archive`, and removes what it wrote. The page Storage and copies
then shows the result with its date. Run it before you take a new provider into use and once
a year. If it says `no` to conditional writes, leave `conditional_writes` at `false`. A run
that was cut short leaves that folder, which you may delete.

`/v1/schema` gives the protocol as an OpenAPI document, for whoever writes another client.

The table `[metrics]` switches on numbers for a monitoring such as Prometheus: what each
target holds, how far it is behind, its free space and last check, waiting jobs, the time to
a preview and the restore tests. They are at `http://127.0.0.1:9464/metrics` by default. In a
container that address is only inside it: set `listen = "0.0.0.0:9464"` there and publish the
port in `compose.yaml` as `127.0.0.1:9464:9464`, never on a public address, since nobody who
reaches it is asked who they are. The numbers name targets, and never a vault, an account or
a file. Those with `_total` start at zero with each start of the service.

To replace a target, add the new one, wait until the page **Storage and copies** shows no
lag, and drain the old one with `state = "draining"` in its table, then restart. The service makes
the copies that are missing elsewhere, reads every target that stays in whole, and then says
that the old one can go: in the log, in an alert and on the page. Set `state = "retired"` and
restart; after that its table and its disk or bucket can go. Its files are yours to erase. When
fewer targets stay than there were copies, say so with `copies` in `[placement]`; without
that the drain waits. The first target cannot be drained: write another one first before.
`state = "read-only"` keeps a target that shall get nothing new.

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

The web page offers the recovery readers at `/download/recovery-reader.zip`, with the
checksum at `/download/recovery-reader.zip.sha256`. Keep that file with your recovery
kit: this server may be gone when you need it. [RESTORE.md](../docs/RESTORE.md) is the
guide for that day; the download holds it too.

PostgreSQL is an index. Losing it never loses content: with the recovery kit and the
objects, `drive-recover` restores every version. The image holds the reader too:

```sh
docker run --rm --network none --user "$(id -u):$(id -g)" -v drive_objects:/objects:ro -v "$PWD":/work --entrypoint drive-recover \
  drive-service restore --key-file /work/kit.txt --source /objects --output /work/restored
```

## Accounts of other people

Without the table `[accounts]` the service has one owner, and nobody else stores anything of their
own. With it, other people can have vaults here that you cannot open. Read this first:

- You answer for their files, also after you stop. Decide how you tell them that the service ends.
- An administrator sees accounts, sizes, jobs and problems, and never a file, a name or a key.
- Prices and payment are not part of the drive.

1. Add the table with your subject at the identity provider, then restart:

   ```toml
   [accounts]
   administrators = ["your-subject"]
   quota_bytes = 107374182400
   ```

   Everybody who has a vault here already keeps it and counts as an account. The console is at
   `https://<host>/console`.
2. To let people keep their files in a bucket of their own, make the key that seals the credentials of
   those buckets in the database, and name it:

   ```sh
   (umask 077; od -An -N32 -tx1 /dev/urandom | tr -d ' \n' >deploy/secrets/customer-storage-key)
   chmod 644 deploy/secrets/customer-storage-key
   echo CUSTOMER_STORAGE_KEY_FILE=./secrets/customer-storage-key >>deploy/.env
   ```

   Then set `storage_key = { file = "/run/secrets/customer-storage-key" }`. Keep a copy apart from the
   backups of the database: a backup alone does not open the credentials, and without the key each
   person has to enter theirs again.
   The service connects only to public https addresses there. `private_storage = true` also allows
   addresses inside your network; use it only when you trust everybody who has an account, because
   they could then make the service talk to its neighbours.
3. In the console, make an invitation and give the code to the person yourself. It shows once, works
   once, and ends after `invitation_days`.

Each step also has a command on the server, for a day without the console. They work beside the
running service: `docker compose -f deploy/compose.yaml exec service drive-service --config /etc/drive/service.toml` and then

| Command | What it does |
| --- | --- |
| `add-administrator <subject>`, `remove-administrator <subject>` | Gives the role and takes it, at once. The last one goes only with `--also-the-last`. A name in `service.toml` is removed there |
| `invite-account [--quota-bytes <n>]` | Prints a code |
| `accounts` | Lists the accounts, their states and their vaults |
| `suspend-account <account>`, `resume-account <account>` | Stops everything new, and lifts that. The person still reads and exports |
| `close-account <account> --vault <vault>...` | Deletes the vaults after `closure_days`. Name each vault that is lost |
| `reopen-account <account>` | Takes a closure back |

The console and the export show what administrators did. After a restore of the database every closure
begins its waiting time again, because somebody may have taken it back after the backup.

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

The command says which backup it takes, and checks the key before it stops anything. The
replaced database is kept, unencrypted, in the volume `before-restore`, and a restore that fails
half way prints the command that brings it back. If you restored the wrong moment, `restore.sh --undo`
goes back; `--kept` lists what is kept, and `--forget` deletes it when all is well. A restore for
which the disk has no room stops nothing. When the service starts it first takes in every revision that storage holds beyond the backup, so no file and no
change that clients saw is lost, whatever the age of the backup.

On a new server, bring `deploy/.env`, `deploy/service.toml`, `deploy/secrets` and the rclone
file too: they are not in the backup. Then run `deploy/restore.sh` before anything else, and
not `docker compose up`, which would start with an empty database. If that happened, the copy
at `BACKUP_REMOTE` is still whole: the backup refuses to write over the backups of another
database, and `restore.sh` restores the lost one.
`deploy/backup/test.sh` tries all of this on a throwaway database.

## The next version of PostgreSQL

A new major version cannot open the data of the one before, and backups belong to their version.
With the new `compose.yaml` in place, and room on the disk for a second database, run:

```sh
deploy/upgrade-database.sh
docker compose -f deploy/compose.yaml up -d
```

It stops the drive, copies the database by a dump into a new volume, compares the rows of every
table, and names the new volume in `.env` as `DATABASE_VOLUME`. If something fails, nothing is
changed. The old volume stays: `deploy/upgrade-database.sh back`, with the old `compose.yaml`,
returns to it, without what was written since. Delete it when all is well; the command is printed.

`BACKUP_REMOTE` in `.env` gets the version at its end, such as `drive-pg18`, because the backups
of the new database must not mix with the old ones. Keep the new `.env` where you keep the old
one: a lost server is restored from the place that it names. Delete the old place when the first
restore test in the new one has passed.
`deploy/backup/upgrade-test.sh` tries this on a throwaway database.

## Convert videos on the server

A server keeps ciphertext and cannot make a video or a song smaller for a slow connection. The converter
changes that for one file at a time, and only for a person who allows it in the player: it gets the
key of that one version, sends a stream of up to 720 or 360 lines, or of a song at 128 kbit/s, while the person plays it, and
forgets the key at the end, on a lock, after 3 minutes without a player, and at a restart.

Know what it means before you switch it on. While somebody plays it, whoever controls this server can
read that file and could copy its key. A copied key goes on opening that version of that file. The
converter has no volume, no swap, no core dump, no way to the internet or the database, and writes no
key or name into a log; but nobody can prove from outside that a server really forgets. Without it,
a [worker](#a-worker) at home makes smaller copies, and the server never reads anything.

It is off until you do two things. In `deploy/.env`:

```sh
COMPOSE_PROFILES=convert
```

And in `service.toml`; in the setup of `deploy/shared` the address is `http://duh-converter:8090`:

```toml
[converter]
url = "http://converter:8090"
```

Then `docker compose -f deploy/compose.yaml up -d --build` and restart the service. On Ubuntu the
converter needs the setting for its sandbox that [a worker](#a-worker) needs too; without it, its log
says so, and nothing converts. Two videos
convert at once, and one more is refused. `CONVERTER_MEMORY` (2g) and `CONVERTER_CPUS` (2) in `.env`
bound it, and the service comes first when both want the processor.

How much two processors do, measured on a fast laptop of 2024 with noisy pictures, which are harder
than most films, at up to 720 lines. A video needs more than 1 to play without a pause:

| Original | Speed |
| --- | --- |
| 1080p, H.264 | 2.5 times as fast as it plays |
| 4K, H.264 | 2.0 |
| 4K, HEVC with 10 bits | 0.9: it stops now and then |
| Two of 1080p at once | 1.1 each |

The processor of a small rented server is often half as fast, so give it four there if two videos
or 4K should play. It used at most 530 MB of memory. To switch it off, take both
lines out and run `docker compose -f deploy/compose.yaml rm -sf converter`.

`compose.yaml` keeps this container out of the swap space of the server. When Docker says at the start
that the kernel cannot limit swap, switch the swap off, or encrypt it.

## Download links on the server

A person can give the server a link, and the server downloads the file straight into the vault, also
while every device of that person is off. The fetcher does it: it gets the link and the public half
of a new key for each file, encrypts what comes, and stores only ciphertext. When the file has arrived, a device of the person signs it, and only then it is in the
vault. It can also unzip a ZIP file on the way, so that each file in it becomes a file of the vault.
The same works for a ZIP file that is in the vault already. Only then does a private key reach the
fetcher: the key of that one file, which the person lends it, and which it holds in memory until it is done.

Know what it means before you switch it on. Whoever controls this server can read each link and what
comes from it, while it passes through, and each ZIP file that a person lets it unzip. Unlike the
converter, the fetcher can reach the internet. The websites see the address of this server, so what people
download is done in your name: switch it on for people whom you trust, and expect that their
downloads use your traffic. The fetcher has no volume, no swap, no core dump and no way to the
database, and writes no link or name into a log. It asks only public addresses on the ports 80 and
443, also after a redirect, so nobody reaches the network of this server through it.

It is off until you do two things. In `deploy/.env`, beside other profiles with a comma, such as
`convert,fetch`:

```sh
COMPOSE_PROFILES=fetch
```

And in `service.toml`; in the setup of `deploy/shared` the address is `http://duh-fetcher:8091`:

```toml
[fetcher]
url = "http://fetcher:8091"
```

Then `docker compose -f deploy/compose.yaml up -d --build` and restart the service. The files count in
the space of the person from the start of the download. `FETCHER_MEMORY` (1536m) in `.env` bounds the
fetcher. When it restarts, the downloads that ran begin again once a device of their person is on.
To switch it off, take both out and run `docker compose -f deploy/compose.yaml rm -sf fetcher`.

## Alerts

The service tells you when a storage target or the database fails, an object is damaged or the
backups stop. Its silence is a sign too, for a watcher outside. Make both secret files, name them
in `deploy/.env`, and switch `[alerts]` on in `service.toml`, with both addresses:

```sh
ALERTS_URL_FILE=./secrets/alerts-url          # an ntfy topic with a long random name
HEARTBEAT_URL_FILE=./secrets/heartbeat-url    # a check of five minutes at healthchecks.io
```

[Alerts](shared/README.md#alerts) says what each one does. Try them after the start:

```sh
docker compose -f deploy/compose.yaml exec service drive-service --config /etc/drive/service.toml test-alert
```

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

## A worker

A second computer that is left on can make the previews that a browser or a small computer
cannot. Nothing depends on it. **It can read the whole vault**, so use only a computer that
you control, and not a rented one that also runs the service.

Install `drive`, FFmpeg and bubblewrap there, and run the daemon as a user of its own:

```sh
sudo useradd --system --home-dir /var/lib/drive-worker --shell /usr/bin/nologin drive-worker
sudo install -m 755 target/release/drive /usr/local/bin/drive
sudo install -m 644 deploy/drive-worker.service /etc/systemd/system/
sudo systemctl enable --now drive-worker
```

Then pair it, with the right to read and to make previews and no other. `worker` below stands
for the command as that user:

```sh
worker() { sudo -u drive-worker env HOME=/var/lib/drive-worker XDG_RUNTIME_DIR=/run/drive-worker drive "$@"; }
worker sign-in --service https://<host> --no-browser     # open the address in a browser of this computer
sudo -u drive-worker sh -c 'umask 077; head -c 32 /dev/urandom | base64 >/var/lib/drive-worker/passphrase'
worker pair --service https://<host> --label worker --capabilities read,derive --passphrase-file /var/lib/drive-worker/passphrase
```

Approve it on your own computer with the code that it shows, then run `worker pair-wait`. You can give it
limits at once: `drive approve <request> --code <code> --label worker --capabilities read,derive --cores 2
--memory 4096 --hours 22:00-06:00`. `drive worker` changes them later; the guide says more.
After a restart of the computer it waits until you unlock it:

```sh
worker unlock --passphrase-file /var/lib/drive-worker/passphrase
```

The service file gives the worker no graphics chip (`PrivateDevices=yes`). To let it encode videos on one, set
`PrivateDevices=no` and add its user to the group that owns `/dev/dri` or `/dev/nvidia*`; the worker tests the
chip before it uses it.

To stop using it, remove it in the devices view like any device.

### A worker in a container

`deploy/worker/` has the same worker as a container. It is a project of its own: it shares no
image, network, volume or secret with the service, also when both run on one computer. The
container has no privilege, a root that it cannot write, no open port and limits for memory,
processor and programs. In the folder of the source:

```sh
docker compose -f deploy/worker/compose.yaml up -d --build
worker() { docker compose -f deploy/worker/compose.yaml exec worker drive "$@"; }
worker sign-in --service https://<host> --no-browser
docker compose -f deploy/worker/compose.yaml exec worker \
  sh -c 'umask 077; head -c 32 /dev/urandom | base64 >/var/lib/drive-worker/passphrase'
worker pair --service https://<host> --label worker --capabilities read,derive \
  --passphrase-file /var/lib/drive-worker/passphrase
```

Approve it as above, then run `worker pair-wait`. After each restart of the container run
`worker unlock --passphrase-file /var/lib/drive-worker/passphrase`. The passphrase then lies in the
same volume as the keys that it protects; to keep it apart, choose one yourself, leave
`--passphrase-file` out and type it.

- `WORKER_MEMORY` (4g), `WORKER_CPUS` (2) and `WORKER_TZ` (UTC, for the hours of an order) can be
  set in the environment of `docker compose`. The limits of `drive worker` hold within them.
- `seccomp.json` is the default profile of Docker with the calls that bubblewrap needs, so that
  each decoder has a sandbox inside the container. On a system that forbids unprivileged user
  namespaces, such as Ubuntu since 23.10
  (`kernel.apparmor_restrict_unprivileged_userns=1`), no sandbox can be made: the worker then says
  so in its log and makes no previews.
- The container has no graphics chip and encodes videos on the processor.
- `docker compose -f deploy/worker/compose.yaml down --volumes` removes it with its keys. Remove it
  in the devices view first.
