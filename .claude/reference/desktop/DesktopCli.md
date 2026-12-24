# Desktop Cli

## Description

The command-line client of the desktop daemon, which exposes the same operations as the GUI for scripts.

## Rules

- It talks only to the daemon over [DaemonIpc](../protocol/DaemonIpc.md#daemon-ipc).
- It queues uploads and downloads, lists and controls jobs, shows evidence, and waits for a job to finish when asked, with an exit status that distinguishes complete, failed and canceled.
- It sets the limits for sending and receiving and the priority of a job.
- It downloads a file or a folder with all that it holds.
- Output can be human-readable or JSON lines.
- It takes ended jobs off the list and changes the unlock passphrase.
- It signs in to the account of a service through the system browser and signs out; scripts can name a file with an account session instead.
- It tests a saved recovery kit, which must restore the probe from storage by itself before recovery counts as ready.
- It lists the vaults set aside on this computer, sets the present one aside and goes back to another.
- It lists folders and creates, renames, moves, trashes and restores entries, each as one signed revision; on an owner device it writes a snapshot and a head checkpoint.
- It plays a file through the trusted playback layer: a loopback address with a random token that serves verified plaintext with seeking to a local player, and stops when the device locks.
- It searches names and paths on the device, and writes the previews of a file after checking who made them.
- It adds, lists, removes and checks the independent read paths of [DeploymentProfiles](../deployment/DeploymentProfiles.md#deployment-profiles). Credentials for a read path are copied from a local credential profile into the daemon, never given as command-line text.
