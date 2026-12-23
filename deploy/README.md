# Self-hosting the drive

The service stores ciphertext and coordinates clients. It never holds a key. The
protocol and the archive format have not had their external review: keep another
copy of files you cannot replace.

## The service

You need a host name, an OpenID Connect provider, and Docker with Compose.

1. At the provider, register two clients:
   - **web**: confidential, redirect `https://<host>/auth/callback`.
   - **desktop**: public, PKCE, redirect `http://127.0.0.1` with any port, scope
     `offline_access`. Its access tokens are JWTs with the audience of the service.
2. In this folder:

   ```sh
   echo "DRIVE_HOST=drive.example.org" > .env
   cp service.toml.example service.toml      # change the marked values
   umask 077
   openssl rand -hex 32 | tr -d '\n' > secrets/database-password
   printf 'postgres://drive:%s@database/drive' "$(cat secrets/database-password)" > secrets/database-url
   printf '%s' 'the web client secret' > secrets/oidc-client-secret
   chmod 644 secrets/database-url secrets/oidc-client-secret   # read by the service's own user
   docker compose up -d --build
   ```

3. `https://<host>/healthz` shows the database and each storage target.

The browser client is at `https://<host>/`.

## Copies

One disk is one copy. Add an S3 target with `replica = true` in `service.toml`, and
give the desktop a read path of its own (`drive access add`). Only the desktop's own
check makes a file count as independently recoverable.

PostgreSQL is an index. Losing it never loses content: with the recovery kit and the
objects, `drive-recover` restores every version. The image holds the reader too:

```sh
docker run --rm -v drive_objects:/objects:ro -v "$PWD":/work --entrypoint drive-recover \
  drive-service restore --key-file /work/kit.txt --source /objects --output /work/restored
```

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
