# Local Writer

## Description

The native command-line writer that creates and changes a vault in the local store of [LocalStore](./LocalStore.md#local-store), with no service, and that keeps the state of its device in an encrypted file.

## Working Name

drive-local

## Device State

- The state of the device is one file, sealed with a key derived from the local unlock passphrase of [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock), which is not an account password. It holds the keys of [KeyRoles](../keys/KeyRoles.md#key-roles), the trust anchor, the identifiers of the vault, the device, its grant, the scope, the root and the system area, the epochs, the recovery recipient, the state of recovery and the last verified head of [HistoryVerification](../publication/HistoryVerification.md#history-verification).
- Only the user of the computer reads the file.
- The program replaces the file whole: it writes a temporary file, syncs it and renames it over the old one, so that a crash leaves the earlier state.
- Each command unlocks the state, verifies the history of the store from the last verified head, makes its change and saves the state with the head it verified. It saves the head also when the change fails later, so the next command verifies only later revisions, and a store that shows a smaller head is refused, as [HistoryVerification](../publication/HistoryVerification.md#history-verification) states.
- A device keeps its own state: `create` refuses when the state file exists.

## Interface

- The commands are `create`, `export-kit`, `verify-kit`, `status`, `ls`, `upload`, `mkdir`, `rename`, `mv`, `trash`, `restore-trash`, `restore-version` and `checkpoint`.
- Every command takes the options `--store` for the directory of [LocalStore](./LocalStore.md#local-store), `--state` for the file of the device state and `--unlock-file` for a file whose first line is the unlock passphrase. Without an unlock file the program asks for the passphrase on the terminal, and a file that holds no passphrase is refused.
- `create` takes `--kit-out` for the file that receives the recovery kit, an optional `--label` for the device, which is `first device` unless the owner gives another, and an optional `--kit-passphrase-file` for a protected kit.
- `export-kit` takes `--kit-out` and writes the kept kit again, to a new file. It works until a kit was tested, and says so afterwards.
- `verify-kit` takes `--kit` and an optional `--kit-passphrase-file`. A protected kit without that file asks for its passphrase on the terminal.
- `upload` takes one or more sources and an optional `--to` that names the destination folder, the root by default.
- `mkdir` and `trash` take a path, `rename` a path and a new name, `mv` a path and a destination folder, `restore-trash` an original path or a node identifier, `restore-version` a path and a revision number, and `checkpoint` the file to write with `--out`.
- `status` reports the vault, the device, the head with its digest and the state of recovery. `ls` reports the folders and files from the root, each file with the revision of its current version and the count of its retained versions, and leaves out the trash, the purged nodes and the system area.
- A command that changes the vault reports the change that it made. An error ends the command with its message on the standard error and a failing exit status, and the vault stays as the committed revisions left it.

## Upload

- An upload lists the sources before it reads them, parents before children, and skips symbolic links and entries that are neither a regular file nor a folder, as [NodeNames](../names/NodeNames.md#node-names) states. It reports each skipped entry with its reason.
- The client core seals the files as segments of [DataSegment](../archive/DataSegment.md#data-segment) and writes them with the manifest of [VersionManifest](../archive/VersionManifest.md#version-manifest) straight into the store. There is no upload session, no receipt and no journal.
- Each source is uploaded on its own. Two sources become two signed revisions, and the selection of one source becomes one signed revision of [CatalogMutation](../catalog/CatalogMutation.md#catalog-mutation). A file whose name the destination folder holds as a file becomes a new version of it, and a folder that the destination holds by that name is merged.
- A source that changed while it was read, and a selection that preflight leaves empty, are refused, and no revision is committed then.
- For each source, the command reports the count of files, new versions, folders and bytes and the revision that committed them.

## Recovery

- `create` makes the vault as [VaultCreation](../keys/VaultCreation.md#vault-creation) describes, with no sign-in, no deployment and no service: its one recovery root is the directory of [LocalStore](./LocalStore.md#local-store). It refuses before it changes anything when the state file or the kit file exists.
- It writes the recovery kit of [RecoveryKit](../keys/RecoveryKit.md#recovery-kit) to the file that the owner names, newly and never over another file, with or without the passphrase that the owner gives, and reports the vault and its first revision. The state of the device keeps the kit sealed until it is tested, and the successful test deletes it. It recommends two copies in separate places and warns when the kit file is on the same file system as the state of the device.
- It says, as [FormatQualification](../archive/FormatQualification.md#format-qualification) requires, that the protocol has not had its external review and that another copy of irreplaceable files must be kept.
- `verify-kit` reopens the kit from the file that the owner gives, unlocks it when it has a passphrase, and checks that it opens this vault by decrypting a fresh challenge, as [VaultCreation](../keys/VaultCreation.md#vault-creation) states.
- It then writes the probe version into the system area when the vault has none, runs the reading and restoring code of [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader) over the store alone, and compares the restored probe bytes with the probe.
- The state becomes recovery ready only when the challenge and the round trip pass. A failure keeps the vault, keeps recovery not ready and reports the outcome of the reader.
- After a command, a vault whose recovery is not ready says so.

## Rules

- The program talks to no service, holds no account and makes no network request. Its only storage root is the directory of [LocalStore](./LocalStore.md#local-store).
- Every change is a signed revision that the client core of [ClientCore](./ClientCore.md#client-core) checks against decrypted state before the writer signs it.
- `checkpoint` writes the head checkpoint of [HeadCheckpoint](../archive/HeadCheckpoint.md#head-checkpoint), signed by this device, to the file that the owner names.
