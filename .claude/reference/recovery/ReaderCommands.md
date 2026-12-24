# Reader Commands

## Description

The commands of the recovery reader, each with what it does and when it ends. Every command takes the kit file and one or more sources.

## Inspect

```
does: Finds the bootstrap at the discovery prefix, checks the trust anchor and format, verifies history across all sources, and reports roots, revisions, recovery epochs, coverage per root, lag, gaps and forks. It lists the locations that the kit and the catalog name, as possibly out of date.
ends: After the report; succeeds when one valid history was found.
```

## List

```
does: Lists folders, files, retained versions and trash at the selected history head or at a given revision, from catalog records alone, without fetching originals.
ends: After the listing.
```

## Verify

```
does: Checks that every object of the selected versions exists and authenticates, and optionally reads every byte and checks the whole-file digests. Prefers verified replicas and reports damaged copies per replica.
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

```
does: Writes the recovered catalog, without content, to a file for scripts and checks. A new vault does not need it: the desktop reads the old archive itself, as [RecoveredImport](./RecoveredImport.md#recovered-import) describes.
ends: After the file is written and synced.
```

## Options

- A history selector for a fork: the reader never picks a branch by length or object time; the owner names one, and the default is to stop and report both.
- A snapshot as the start, for a history with a lost revision. The option names its revision, and the outcome stays missing revision.
- A selection that does not exist (path, version, branch or a revision above the head) ends with a usage message and writes nothing. The reader never takes another state instead.
- When no source gives the vault, because it is elsewhere or access fails, the reader lists the locations that the kit names.
- Control characters in names are shown as escapes, so that no name can change what the reader seems to say.
- A source can remap a locator prefix, for a root copied to another bucket.
- Forced Windows naming rules for a destination.
- Salvage mode, explicit, writes unauthenticated bytes to a separate folder named as unverified, never as verified.

## Illustrations

- drive-recover inspect --source s3://archive/vault/ --endpoint https://fsn1.your-objectstorage.com --profile archive-read --key-file /offline/vault.key
- drive-recover restore --source /mnt/archive-copy --key-file /offline/vault.key --path /Projects --output /restore
