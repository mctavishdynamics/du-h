# Tasks

## Description

The tasks that put the drive on the computer of a person and on a server, run in the source of the project as `cargo xtask <task>`.

## Tasks

- `cargo xtask install-desktop` builds the desktop client and installs it for the user who runs it, and updates an installed one, as [DesktopInstall](./DesktopInstall.md#desktop-install) describes.
- `cargo xtask deploy <server>:<folder>` builds the committed version of the service and updates a server of the self-hosted deployment over ssh, as [ServerUpdate](./ServerUpdate.md#server-update) describes.
- `cargo xtask uninstall-desktop` removes the installed client, `install-reader` installs the recovery readers alone, `test-deploy` tries a version on this computer, `update-images` looks up the newest images that the containers use, and `test-setup` prepares what the tests need.

## Command

- A run with no task, or with `help`, `--help` or `-h`, prints the tasks with what each one does, and succeeds.
- A task that the command does not know fails, names the task, and prints the same list.
- A task that fails writes its reason and ends with a failure status; a task that succeeds ends with success.
