# Desktop Cli

## Description

The command-line client of the desktop daemon, which exposes the same operations as the GUI for scripts.

## Rules

- It talks only to the daemon over [DaemonIpc](../protocol/DaemonIpc.md#daemon-ipc), except that the same program runs the daemon in the foreground, which the user service manager starts. With its worker option, that daemon also takes the processing jobs that other devices left, as [HeadlessClient](../worker/HeadlessClient.md#headless-client) describes.
- It queues uploads and downloads, lists and controls jobs, shows evidence, and waits for a job to finish when asked, with an exit status that distinguishes complete, failed, canceled and blocked. A locked device and a paused job end the wait too, each with a status of its own, unless the person asks to wait through them. On a terminal it shows how far the job is and how fast.
- It shows what changes while it happens, from the events of [DaemonIpc](../protocol/DaemonIpc.md#daemon-ipc): the state and each step of a transfer once. A script gets each event as one line of JSON.
- It uploads several files, and folders with all that they hold. The daemon walks a folder: it follows no link, makes the folders that are missing, keeps empty ones, names what it left out and why, and goes on after a restart in the middle.
- A file whose name the folder has already becomes a new version, a second file or none only by the choice of the person. A script without a choice gets an error and nothing is queued. A name that comes into the folder later blocks the job.
- On request it uploads only what is new or changed, which brings a folder in the vault up to date. A file with the size and modified time of the file in the vault is the same; when only the time differs, the content decides, which is compared here and not sent. What is on its way already is not queued again. It says how many files were left out, and it deletes nothing in the vault.
- It starts a [RemoteDownload](../transfer/RemoteDownload.md#remote-download), lists and cancels them, and waits for one when asked. A script says with an option whether a ZIP file is unzipped. On a terminal it asks.
- It lets the server unzip a ZIP file of the vault, as the same [RemoteDownload](../transfer/RemoteDownload.md#remote-download).
- It imports what a local folder holds into a folder of the vault, says in a dry run what that would do, and compares the two after it, as [Migration](../operations/Migration.md#migration) describes. The comparison ends with status 1 when anything differs and 2 when it could not be made.
- It starts and controls a [RecoveredImport](../recovery/RecoveredImport.md#recovered-import), and waits for it when asked, with a status of its own when something was left out.
- It starts and controls a [RecoveredRestore](../recovery/RecoveredRestore.md#recovered-restore). A wait ends with the exit code of the reader.
- It lists the versions of a file and the trash, and makes an earlier version the current one again.
- It empties the trash in one revision, after it said how many items and how much space that is and the person confirmed.
- It shows the used and free space, whether every storage has the newest revision, and the state of the database backup.
- It shows and sets the [VersionLimit](../storage/VersionLimit.md#version-limit): it lists what would go and asks, and a script confirms with an option.
- It sets the limits for sending and receiving, the number of segments that move at once, and the priority of a job, and it pauses or resumes one job or all of them.
- It gives a blocked job another folder or name, or makes an upload a new version of the file that has its name, and starts a job again that failed or whose source changed.
- It downloads a file or a folder with all that it holds.
- It reads one file back, and with `verify --all-unverified` it starts a [VerificationRun](../evidence/VerificationRun.md#verification-run) over the whole vault. The run goes on after a file that does not verify and names each such file with its reason. It shows the file that it reads and how many files are done of all, and `verify --stop` ends the run.
- Output can be human-readable or JSON lines. For people, lists are tables with sizes and times, and no name can move the cursor or turn text around: such characters are shown as their codes.
- For people, every other answer is a sentence that says what was done and, where something is left to do, the command for it. An error has no codes and no addresses of the service. The JSON form keeps them.
- A path that this device does not know is looked up at the service before it is refused, because another device may have made it. An upload to a folder that is not in the vault is refused before anything is queued.
- Without the service it lists a folder as this device saw it last, and says so.
- The status says when the service refuses the device, when a job waits for the person, and on an owner device when the recovery kit was never tested.
- A new request to join a vault withdraws the one before it.
- A passphrase is typed without an echo, a new one twice, or comes from a file or from standard input. It is never an argument.
- Before it revokes a device it shows its name, rights and last use, and asks; a script must confirm with an option.
- An approval says what the device asks for and what it gets. More than to read and contribute is agreed to by a person or named in the command.
- It takes ended jobs off the list and changes the unlock passphrase.
- It signs in to the account of a service through the system browser and signs out; scripts can name a file with an account session instead.
- It creates a vault as [VaultCreation](../keys/VaultCreation.md#vault-creation) describes, and unlocks and locks the device with the passphrase or through the platform keystore, which it turns on and off, as [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock) describes.
- On a new device it asks to join the vault of an account and shows the code of [DevicePairing](../keys/DevicePairing.md#device-pairing). On an owner device it lists the pending requests, approves one with the code that the person types, rejects it, lists the devices and revokes one, as [Revocation](../keys/Revocation.md#revocation) describes.
- It tests a saved [RecoveryKit](../keys/RecoveryKit.md#recovery-kit), which must restore the probe from storage by itself before recovery counts as ready, and it makes a new kit file from a saved one with the present storage locations.
- On an owner device it purges an item with its history, or one version, after the confirmation that [Trash](../catalog/Trash.md#trash) requires, and it signs, lists and cancels the deletion plans of [GarbageCollection](../storage/GarbageCollection.md#garbage-collection).
- It lists the vaults set aside on this computer, sets the present one aside and goes back to another.
- It lists folders and creates, renames, moves, trashes and restores entries, each as one signed revision; on an owner device it writes a snapshot and a head checkpoint.
- It plays a file through the trusted playback layer: a loopback address with a random token that serves verified plaintext with seeking to a local player, and stops when the device locks.
- It searches names and paths on the device, and writes the previews of a file after checking who made them.
- It adds, lists, removes and checks the independent read paths of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles). Credentials for a read path are copied from a local credential profile into the daemon, never given as command-line text.
- On a service with several accounts it accepts the invitation of the account, shows the account with its state, sets and removes the [CustomerStorage](../storage/CustomerStorage.md#customer-storage) with credentials from a local credential profile, and asks for and takes back a closure, after it named what is lost. On every service it writes the data export of [AccountLifecycle.dataExport](../trust/AccountLifecycle.md#data-export) into a folder.
- It shows the vault as a folder and ends that, as [VaultMount](./VaultMount.md#vault-mount) describes.
- It begins, lists, pauses, answers and ends a synchronized folder, as [FolderSync](./FolderSync.md#folder-sync) describes.
- On macOS and Windows it sets whether the daemon starts at a sign-in, as [DesktopPlatforms](./DesktopPlatforms.md#desktop-platforms) describes.

## Interface

- With JSON output, each answer is one JSON object on a line.
- `wait`, and `upload`, `import` or `download` when they wait, exit with status 0 for a job that completed, 3 for one that failed, 4 for one that was canceled, 5 for one that is blocked, 6 when the device is locked and 7 for one that is paused. After several jobs, the last status that is not 0 counts. A pairing that ended without approval, a read path whose check failed and a file that did not verify exit with status 3.
- Any other failure exits with status 1 and writes its reason to standard error, or, with JSON output, to standard output as a line that holds `ok` false and the reason.
- `wait` ends with an error when the time it allows runs out.
- `use-vault` takes the start of an identifier and refuses one that matches no vault set aside or more than one.
- `verify` checks one file. `verify --all-unverified` starts a [VerificationRun](../evidence/VerificationRun.md#verification-run) over the whole vault and waits for it, and `verify --stop` ends a run that is going on. It names the file it reads and how many files are done of all. When one of the files did not verify, the command exits with status 3 after it checked the others.
- `limit` takes a rate such as `500K` or `2M` per second, or `none` to remove a limit. `priority` takes `high`, `normal` or `low`.
- `pair` asks for full access unless it names other capabilities, and `approve` gives what the device asked for unless it names others. It says what that is and asks first. Without a terminal, more than read and contribute is given only when it is named.
- `full-access` asks for full access for a device that joined with less.
- `purge` refuses to act until `--yes` confirms it.
- `sign-in` opens the address of the sign-in in the browser of the system, or prints it when asked not to open a browser, and waits for the outcome.
