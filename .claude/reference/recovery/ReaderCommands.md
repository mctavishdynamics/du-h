# Reader Commands

## Description

The commands of the recovery reader, each with what it does and when it ends. Every command takes the kit file and one or more sources.

## Inspect

```
does: Finds the bootstrap at the discovery prefix, checks the trust anchor and format, verifies history across all sources, and reports roots, revisions, recovery epochs, coverage per root, lag, gaps and forks, and the count of records that recovery does not need. It also states the archive format and its name key, the devices that hold a grant, the snapshots that verified against the replay, the damaged copies and the catalog anomalies.
ends: After the report; succeeds when one valid history was found.
```

## List

```
does: Lists folders, files, retained versions and trash at the selected history head or at a given revision, from catalog records alone, without fetching originals. A name that breaks the vault name rules is marked.
ends: After the listing.
```

## Verify

```
does: Checks that every object of the selected versions exists and authenticates, and optionally reads every byte and checks the whole-file digests. Prefers verified replicas and reports damaged copies per replica. The selected versions are every current and retained version that is not purged, in the subtree of the path and including trash, and a path that the catalog does not hold is the usage outcome.
ends: After a summary of verified, missing and damaged objects.
```

## Restore

```
does: Restores one version, a subtree, or the whole vault with all retained versions, into an output directory, through the rules of restore writing.
ends: When every selected entry is written and verified, or with a distinct outcome that lists what was not.
```

## Resume

```
does: Running the same restore again with the same output continues from the restore journal in the output and fetches only what is missing.
ends: As restore.
```

## Export Catalog

```
does: Writes the recovered catalog, without content, to a file that a fresh vault can import, so that names and history can seed a new vault. The root node itself and, unless the owner asks for it, the reserved system area stay out of the file.
ends: After the file is written and synced.
```

## Options

- A history selector for a fork: the reader never picks a branch by length or object time; the owner names one, and the default is to stop and report both.
- A source can remap a locator prefix, for a root copied to another bucket.
- Forced Windows naming rules for a destination.
- Salvage mode, explicit, writes what can be decrypted of a damaged or missing version into a separate folder named as unverified, at the same relative path under a name marked as unverified and with zeros where a part could not be read, never as verified.
- The reserved system area of the vault is left out of the listing, the verification, the restore and the catalog export unless the owner asks for it.

## Interface

- The commands are `inspect`, `list`, `verify`, `restore` and `export-catalog`.
- Every command takes the kit with `--key-file`, one or more `--source` roots, a `--branch` selector for a fork, a `--revision` number for the catalog at that revision, a `--checkpoint` file and the option that includes the reserved system area.
- The passphrase of a protected kit comes from the file named by `--passphrase-file`, whose first line is the passphrase, and from the terminal when no file is given. A reader that has no terminal and no passphrase file ends with the usage outcome.
- An S3 root takes `--endpoint`, `--region`, `--profile` and `--virtual-hosted`. Without them the credential profile gives the endpoint and the region. Without an endpoint the reader uses the provider endpoint of the region, and without a region us-east-1. The profile is `default` unless `--profile` names another, and it is read from the local AWS-compatible credential file, whose region and endpoint may also be in the local config file. The bucket is in the path of a request unless `--virtual-hosted` puts it in the host.
- Verify takes a `--path` to one entry, and `--full` to read every byte.
- Restore takes `--output`, a `--path`, a `--version` selector, an option for only the current versions, the option for trash, a collision policy of `skip`, `keep-both` or `overwrite`, the forced Windows rules and the salvage mode.
- Export takes the file path with `--output`.

## Illustrations

- drive-recover inspect --source s3://archive/vault/ --endpoint https://fsn1.your-objectstorage.com --profile archive-read --key-file /offline/vault.key
- drive-recover restore --source /mnt/archive-copy --key-file /offline/vault.key --path /Projects --output /restore
