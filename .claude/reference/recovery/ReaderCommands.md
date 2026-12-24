# Reader Commands

## Description

The commands of the recovery reader, each with what it does and when it ends. Every command takes the kit file and one or more sources.

## Inspect

```
does: Finds the bootstrap at the discovery prefix, checks the trust anchor and format, verifies history across all sources, and reports roots, revisions, recovery epochs, coverage per root, lag, gaps and forks, and the count of records that recovery does not need. It lists the locations that the kit and the catalog name, as possibly out of date. It also states the archive format and its name key, the devices that hold a grant, the snapshots that verified against the replay, the damaged copies and the catalog operations that were skipped.
ends: After the report; succeeds when one valid history was found.
```

## List

```
does: Lists folders, files, retained versions and trash at the selected history head or at a given revision. Names, places and versions come from the catalog records, and the size of a file comes from its signed manifest. No segment is fetched. A file whose manifest is missing or cannot be opened is listed with that reason in place of its size. A name that breaks the vault name rules is marked.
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
ends: When every selected entry is written and verified, or with a distinct outcome that lists what was not. Trash that was not selected is counted and named with the option that restores it.
```

## Resume

```
does: Running the same restore again with the same output continues from the restore journal in the output and fetches only what is missing.
ends: As restore.
```

## Export Catalog

### Does

Writes the recovered catalog at the selected revision, without content, to a file for scripts and checks. The file has the form below in every reader. A new vault does not need it: the desktop reads the old archive itself, as [RecoveredImport](./RecoveredImport.md#recovered-import) describes.

### Form

#### Document

- The file is one JSON object in UTF-8 without a byte order mark. White space and the order of the fields of an object have no meaning. The order of a list has.
- Every field below is present in every file. A field without a value is `null` and is never left out. A reader writes no other field.
- An identifier or a digest is lowercase hexadecimal text, 32 characters for an identifier and 64 for a digest. A number is an integer without a fraction or an exponent. It can need all 64 bits, so an importer never reads it as a floating-point number.

#### Fields

- `format`, the text `drive-catalog-export/1`.
- `vaultId`, the vault identifier.
- `revision`, the number of the last revision that the catalog applied, or 0 when none applied.
- `headDigest`, the digest of the verified head of the selected history, also when an earlier revision was asked for, or `null` when there is no single verified head.
- `freshness`, the statement about freshness that the reader reports, as text for people. Its words can differ between readers.
- `rootId`, the node identifier of the root, or `null` when the catalog has no root.
- `nodes`, the list of the nodes, in ascending byte order of their node identifiers.

#### Node

- `nodeId`, the node identifier.
- `kind`, the text `folder` or `file`.
- `parentId`, the node identifier of the parent. A node in trash keeps the parent that it had.
- `nameBase64`, the exact name bytes in standard base64 with padding. This field is the name; the next two are for people.
- `name`, the name as text. Each maximal part of the bytes that is not valid UTF-8 becomes one U+FFFD character.
- `path`, a slash and then the `name` texts from the child of the root down to the node, joined with slashes. It follows the parents, so a node in trash or below a folder in trash shows the path that it would have outside trash.
- `mtimeNs`, the modification time that the operation which created the node recorded, in nanoseconds since the Unix epoch, or `null` when it recorded none.
- `trashed`, `null`, or for a node that was itself moved to trash an object with `revision`, the number of the revision that moved it, and `originalParent`, the node identifier of its parent at that time. A node that only lies below a folder in trash has `null`.
- `purged`, `true` or `false`.
- `versions`, the list of the versions in the order in which they were committed, purged ones included. A folder has an empty list.

#### Version

- `versionId`, the version identifier.
- `manifestDigest`, the digest of its manifest.
- `revision`, the number of the revision that committed the version.
- `current`, `true` for the current version of the file and otherwise `false`.
- `purged`, `true` or `false`.
- `size`, the original size in bytes, `fileDigest`, the whole-file digest, and `mtimeNs`, the source modification time in nanoseconds since the Unix epoch, all three from the manifest. All three are `null` when the manifest is missing, does not verify or cannot be opened.

#### Left Out

- The root is not in `nodes`.
- The nodes of the reserved system area are not in `nodes` unless the owner asks for them. A node belongs to that area when it or a folder above it carries the system mark.
- Every other node is in `nodes`, also in trash or purged.

### Ends

After the file is written and synced.

## Options

- A history selector for a fork: the reader never picks a branch by length or object time; the owner names one, and the default is to stop and report both.
- A snapshot as the start, for a history with a lost revision. The option names its revision, and the outcome stays missing revision.
- A selection that does not exist (path, version, branch or a revision above the head) ends with a usage message and writes nothing. The reader never takes another state instead.
- When no source gives the vault, because it is elsewhere or access fails, the reader lists the locations that the kit names.
- Control characters in names are shown as escapes, so that no name can change what the reader seems to say.
- A source can remap a locator prefix, for a root copied to another bucket.
- Forced Windows naming rules for a destination.
- Salvage mode, explicit, writes what can be decrypted of a damaged or missing version into a separate folder named as unverified, at the same relative path under a name marked as unverified and with zeros where a part could not be read, never as verified.
- The reserved system area of the vault is left out of the listing, the verification, the restore and the catalog export unless the owner asks for it.

## Interface

- The commands are `inspect`, `list`, `verify`, `restore` and `export-catalog`.
- Every command takes the kit with `--key-file`, one or more `--source` roots, a `--branch` selector for a fork, a `--revision` number for the catalog at that revision, a `--checkpoint` file with a saved head checkpoint and the option that includes the reserved system area.
- A checkpoint that the owner saved is given with `--checkpoint`. The reader also judges the checkpoints that a source holds, as [HistoryVerification.claims](../publication/HistoryVerification.md#claims) states.
- The passphrase of a protected kit comes from the file named by `--passphrase-file`, whose first line is the passphrase, and from the terminal when no file is given. A reader that has no terminal and no passphrase file ends with the usage outcome.
- An S3 root takes `--endpoint`, `--region`, `--profile` and `--virtual-hosted`. Without them the credential profile gives the endpoint and the region. Without an endpoint the reader uses the provider endpoint of the region, and without a region us-east-1. The profile is `default` unless `--profile` names another, and it is read from the local AWS-compatible credential file, whose region and endpoint may also be in the local config file. The bucket is in the path of a request unless `--virtual-hosted` puts it in the host.
- Verify takes a `--path` to one entry, and `--full` to read every byte.
- Restore takes `--output`, a `--path`, a `--version`, an option for only the current versions, the option for trash, a collision policy of `skip`, `keep-both` or `overwrite`, the forced Windows rules, the salvage mode and `--ignore-space`.
- `--from-snapshot` names the revision of the snapshot that a history with a lost revision starts from.
- `--version` takes the number of the revision that committed a version, together with a `--path`. For one file it restores only that version. For a folder, `/` included, it restores the folder with only the versions that this revision committed, and leaves the other files out; the option for trash works as without a version. Without a path, or when nothing selected has a version of that revision, the outcome is usage.
- The option for trash works with and without a `--path`, as [RestoreWriting](./RestoreWriting.md#restore-writing) states. A path that only names something in trash needs that option, and without it the outcome is usage. When a live entry and an entry in trash have the same path, the path names the live one.
- Export takes the file path with `--output`.

## Illustrations

- drive-recover inspect --source s3://archive/vault/ --endpoint https://fsn1.your-objectstorage.com --profile archive-read --key-file /offline/vault.key
- drive-recover restore --source /mnt/archive-copy --key-file /offline/vault.key --path /Projects --output /restore
