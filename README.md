# The drive

A self-hosted drive for large files whose clients encrypt before anything leaves the
computer. The server stores ciphertext and coordinates; it holds no key, unless you
let it convert one video or song while you play it. A file that you tell it to download from a link passes
through it before it is encrypted, and it can unzip one ZIP file that you lend it. An operator
switches these on. With the
recovery kit and a copy of the stored objects, every file and version comes back without
the server, its database or an account.

**State:** in use by one owner. The protocol and the archive format had no review from
outside yet, so keep another copy of files that you cannot replace.

## I lost everything. How do I get my files back?

You need the recovery kit (a text file or its printout) and any copy of the objects: the
folder of the server, a copy of it, or the S3 bucket. Nothing else, and no server. On a
computer with [Rust](https://rustup.rs), in this folder:

```sh
cargo run --release -p drive-recover -- restore --key-file kit.txt --source /path/to/objects --output restored
```

For a bucket, use `--source s3://bucket/prefix --endpoint https://... --region ... --profile name`;
the profile is one of `~/.aws/credentials`. Run the command again to continue after an
interruption. `inspect` in place of `restore` (without `--output`) shows what is there first.

A second reader, written in Go without any code of the first, does the same from a folder:

```sh
cd readers/go
go run ./cmd/drive-recover-go restore --key-file ../../kit.txt --source /path/to/objects --output ../../restored
```

The daemon does it too, without a vault or a service: `drive restore-recovered start --help`.

If neither runs any more, [docs/ARCHIVE-FORMAT.md](docs/ARCHIVE-FORMAT.md) describes the
stored bytes completely, with test cases in `fixtures/`.

To bring the server back too, see [The server is lost](deploy/shared/README.md#the-server-is-lost).

## Use it

[docs/GUIDE.md](docs/GUIDE.md) is the guide for the owner: the first setup, a second device, moving
files in, the yearly recovery drill, and what to do when a device, the kit or the server is lost. The
web app shows it under Help.

## What is where

| Folder | |
| --- | --- |
| `spec/` | The specification, in Piton, from `spec/Drive.pi`. The code follows it, never the reverse. |
| `docs/GUIDE.md` | The guide for the owner |
| `docs/RESTORE.md` | The guide that comes with the download of the recovery reader |
| `docs/ARCHIVE-FORMAT.md` | The archive format, the contract of every writer and reader |
| `crates/drive-archive` | The format: records, encryption and signatures |
| `crates/drive-client`, `drive-remote` | The client core and its connection to the service |
| `crates/drive-writer` | A writer for tests, which makes the fixtures |
| `crates/drive-daemon` | The daemon of a computer, which holds the keys and transfers, and the command `drive` |
| `crates/drive-service`, `drive-protocol` | The service and what it speaks |
| `crates/drive-web`, `web/` | The client core for browsers, and the web app in `web/app` |
| `crates/drive-recover`, `readers/go` | The two recovery readers |
| `desktop/` | The window for Linux, `drive-desktop` |
| `fixtures/` | Archives that every reader must read, whole and damaged |
| `deploy/` | Containers, backups and restore |
| `crates/xtask`, `scripts/` | Tasks of this repository |

## Run it

- Try it on this computer, with a sign-in of its own: `deploy/try.sh`
- Host it: [deploy/README.md](deploy/README.md), or [deploy/shared/README.md](deploy/shared/README.md)
  beside other sites
- Install the desktop app: take the package of your system from the releases on GitHub, or
  build it here on Linux with `cargo xtask install-desktop`
- Update a server: `cargo xtask deploy <server>:<folder>`. The server pulls the images that
  GitHub publishes for each push to `main` that passed its checks. The long conformance run
  is only for a tagged release.

## Build and test

Rust comes in the version that `rust-toolchain.toml` names, by itself with rustup. The web app
needs Node, the second reader Go.

```sh
cargo build --workspace
cargo xtask test-setup                       # once: a test database and test programs
. target/test-env.sh
scripts/test-parallel.sh                     # all Rust tests, or those that you name
scripts/conformance.sh                       # all of it in the three readers and Firefox
scripts/check-dependencies.sh                # known problems of the libraries; needs cargo-deny
deploy/backup/test.sh                        # backup and restore, with Docker
deploy/backup/upgrade-test.sh                # the next major version of PostgreSQL, and back
deploy/shared/test.sh                        # the backup of the sign-in beside other sites
cargo xtask test-deploy                      # both images, as they go to a server
```

A test whose needs are missing fails and says what it needs. With `DRIVE_TEST_ALLOW_SKIP=1`
it is left out, and the run says so. A change of the archive format, a writer or a reader
counts only after `scripts/conformance.sh` passed with nothing left out.

`cargo xtask update-images` renews the base images of the containers; commit the result.

## Terms

Not open source; see [LICENSE](LICENSE). The archive format, the Go reader and the fixtures
may be used under Apache-2.0, so that anybody can recover files without the drive.
