# Desktop Cli

## Description

The command-line client of the desktop daemon, which exposes the same operations as the GUI for scripts.

## Rules

- It talks only to the daemon over [DaemonIpc](../protocol/DaemonIpc.md#daemon-ipc).
- It queues uploads and downloads, lists and controls jobs, shows evidence, and waits for a job to finish when asked, with an exit status that distinguishes complete, failed, canceled and blocked. A locked device and a paused job end the wait too, each with a status of its own, unless the person asks to wait through them. On a terminal it shows how far the job is and how fast.
- It uploads several files, and folders with all that they hold. The daemon walks a folder: it follows no link, makes the folders that are missing, keeps empty ones, names what it left out and why, and goes on after a restart in the middle.
- A file whose name the folder has already becomes a new version, a second file or none only by the choice of the person. A script without a choice gets an error and nothing is queued. A name that comes into the folder later blocks the job.
- On request it uploads only what is new or changed, which brings a folder in the vault up to date. A file with the size and modified time of the file in the vault is the same; when only the time differs, the content decides, which is compared here and not sent. What is on its way already is not queued again. It says how many files were left out, and it deletes nothing in the vault.
- It imports what a local folder holds into a folder of the vault, says in a dry run what that would do, and compares the two after it, as [Migration](../operations/Migration.md#migration) describes. The comparison ends with status 1 when anything differs and 2 when it could not be made.
- It starts and controls a [RecoveredImport](../recovery/RecoveredImport.md#recovered-import), and waits for it when asked, with a status of its own when something was left out.
- It starts and controls a [RecoveredRestore](../recovery/RecoveredRestore.md#recovered-restore). A wait ends with the exit code of the reader.
- It lists the versions of a file and the trash, and makes an earlier version the current one again.
- It empties the trash in one revision, after it said how many items and how much space that is and the person confirmed.
- It shows the used and free space, whether every storage has the newest revision, and the state of the database backup.
- It shows and sets the [VersionLimit](../storage/VersionLimit.md#version-limit): it lists what would go and asks, and a script confirms with an option.
- It sets the limits for sending and receiving and the priority of a job.
- It downloads a file or a folder with all that it holds.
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
- It tests a saved recovery kit, which must restore the probe from storage by itself before recovery counts as ready.
- It lists the vaults set aside on this computer, sets the present one aside and goes back to another.
- It lists folders and creates, renames, moves, trashes and restores entries, each as one signed revision; on an owner device it writes a snapshot and a head checkpoint.
- It plays a file through the trusted playback layer: a loopback address with a random token that serves verified plaintext with seeking to a local player, and stops when the device locks.
- It searches names and paths on the device, and writes the previews of a file after checking who made them.
- It adds, lists, removes and checks the independent read paths of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles). Credentials for a read path are copied from a local credential profile into the daemon, never given as command-line text.
