# Desktop Cli

## Description

The command-line client of the desktop daemon, which exposes the same operations as the GUI for scripts.

## Rules

- It talks only to the daemon over [DaemonIpc](../protocol/DaemonIpc.md#daemon-ipc).
- It queues uploads and downloads, lists and controls jobs, shows evidence, and waits for a job to finish when asked, with an exit status that distinguishes complete, failed and canceled.
- Output can be human-readable or JSON lines.
