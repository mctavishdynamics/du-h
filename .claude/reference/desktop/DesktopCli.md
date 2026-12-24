# Desktop Cli

## Description

The command-line client of the desktop daemon, which exposes the same operations as the GUI for scripts.

## Rules

- It talks only to the daemon over [DaemonIpc](../protocol/DaemonIpc.md#daemon-ipc), except that the same program runs the daemon in the foreground, which the user service manager starts. With its worker option, that daemon also takes the processing jobs that other devices left, as [HeadlessClient](../worker/HeadlessClient.md#headless-client) describes.
- It queues uploads and downloads, lists and controls jobs, shows evidence, and waits for a job to finish when asked, with an exit status that distinguishes complete, failed, canceled and blocked.
- It sets the limits for sending and receiving, the number of segments that move at once, and the priority of a job, and it pauses or resumes one job or all of them.
- It downloads a file or a folder with all that it holds. It resumes a blocked download into another folder and a blocked upload as a new version of the changed source, and answers a name collision with a new version or with both kept.
- Output can be human-readable or JSON lines.
- It reads a passphrase and an account session from files, never from an argument of the command.
- It signs in to the account of a service through the system browser and signs out; scripts can name a file with an account session instead.
- It creates a vault as [VaultCreation](../keys/VaultCreation.md#vault-creation) describes, from the account session, the local passphrase and the file that receives the kit. It unlocks and locks the device with the passphrase of a file or through the platform keystore, which it turns on and off, as [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock) describes.
- It tests a saved [RecoveryKit](../keys/RecoveryKit.md#recovery-kit), which must restore the probe from storage by itself before recovery counts as ready, and it makes a new kit file from a saved one with the present storage locations.
- It lists the vaults set aside on this computer, sets the present one aside and goes back to another.
- On a new device it asks to join the vault of an account and shows the code of [DevicePairing](../keys/DevicePairing.md#device-pairing); on an owner device it lists the pending requests, approves one with the code that the person types, rejects it, lists the devices and revokes one, as [Revocation](../keys/Revocation.md#revocation) describes.
- It lists folders and the trash, and creates, renames, moves, trashes and restores entries, each as one signed revision. A restore from trash can name a folder or keep both. It lists the versions of a file and restores one, and shows how far each storage target covers the history. On an owner device it writes a snapshot and a head checkpoint.
- On an owner device it purges a file or a folder with its history, or one version of it, after the confirmation that [Trash](../catalog/Trash.md#trash) requires, and it signs, lists and cancels the deletion plans of [GarbageCollection](../storage/GarbageCollection.md#garbage-collection).
- It plays a file through the trusted playback layer: a loopback address with a random token that serves verified plaintext with seeking to a local player, and stops when the device locks. On request it asks for the streaming copies of the videos in a folder and makes those that are missing, as [VideoPlayback](../media/VideoPlayback.md#video-playback) describes.
- It searches names and paths on the device, and writes the previews of a file after checking who made them.
- It adds, lists, removes and checks the independent read paths of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles). Credentials for a read path are copied from a local credential profile into the daemon, never given as command-line text.

## Interface

- The commands are `daemon`, `status`, `sign-in`, `sign-out`, `vaults`, `set-aside`, `use-vault`, `create-vault`, `test-kit`, `refresh-kit`, `unlock`, `keyring`, `lock`, `upload`, `download`, `limit`, `priority`, `pair`, `pair-wait`, `pairings`, `approve`, `reject`, `devices`, `revoke`, `preview`, `play`, `streaming-copies`, `search`, `ls`, `mkdir`, `rename`, `mv`, `trash`, `untrash`, `purge`, `gc`, `snapshot`, `access`, `jobs`, `pause`, `resume`, `cancel` and `wait`. The command `gc` has `plan`, `list` and `cancel`; `access` has `add`, `remove`, `list` and `check`.
- Human output is one line for each job, or one line of a name and its value for each field of the answer. With JSON output, each answer is one JSON object on a line.
- `wait`, and `upload` or `download` when they wait, exit with status 0 for a job that completed, 3 for one that failed, 4 for one that was canceled and 5 for one that is blocked. A pairing that ended without approval, and a read path whose check failed, exit with status 3. Any other failure exits with status 1 and writes its reason to standard error, or, with JSON output, to standard output as a line that holds `ok` false and the reason.
- `wait` ends with an error when the time it allows runs out.
- `use-vault` takes the start of an identifier and refuses one that matches no vault set aside or more than one.
- `limit` takes a rate such as `500K` or `2M` per second, or `none` to remove a limit. `priority` takes `high`, `normal` or `low`.
- `pair` asks for read and contribute unless it names other capabilities, and `approve` gives what the device asked for unless it names others. Capabilities are named from read, contribute, derive and verify.
- `purge` refuses to act until `--yes` confirms it.
- `sign-in` opens the address of the sign-in in the browser of the system, or prints it when asked not to open a browser, and waits for the outcome.
