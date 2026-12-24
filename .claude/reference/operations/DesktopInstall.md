# Desktop Install

## Description

How the task `cargo xtask install-desktop` builds the desktop client and installs it for the user who runs it, and how a second run updates an installed copy.

## Steps

- It needs the home folder of the user. It uses the data folder and the configuration folder that the XDG variables name when they hold an absolute path, and `~/.local/share` and `~/.config` otherwise.
- Before the long build it checks that the libraries that the window links can be linked, so a missing one fails the task before the build.
- It builds the command with its daemon as `drive`, the window as `drive-desktop` and the recovery readers, in release mode. The reader in Go is left out, with a note, where Go is not installed.
- All programs are built before anything is installed, so a build that fails leaves the installed copy as it was.

## Libraries

- The window links `freetype`, `xcb`, `xkbcommon` and `xkbcommon-x11`, whose packages on Arch are `freetype2`, `libxcb`, `libxkbcommon` and `libxkbcommon-x11`. The task fails naming each library that is missing, the command that installs them on Arch, and the development packages of the same libraries on other systems.

## Files

- The programs go into `~/.local/bin`, as programs that the user can run.
- The user service goes into the systemd user unit folder, and the menu entry into the applications folder of the data folder of the user.
- The menu entry names the window by its full path in `~/.local/bin`, because that folder is not in the path of every desktop session.
- The icon of the application is installed as a scalable icon under the name that the menu entry uses.
- Each file is written whole beside its place and then renamed into it, so that no reader sees half a file, and a program that runs keeps the file it started with.

## Daemon

- When the user service manager does not run for the user, the install succeeds without starting the daemon, says that it did not start it, and names the command that runs the daemon in the foreground.
- Otherwise the install reloads the units of the user, enables the service, and restarts it. It says whether it started the daemon or restarted it.
- When the service was not running and a daemon that the user started answers on the socket of the daemon in the runtime folder, that daemon keeps running: the install says so, and names the command that stops it and the command that starts the installed service.
- The install fails when the service does not run a second after the restart, and names the journal of the service.

## Result

- The install says that the client is installed, that the window opens from the menu of the desktop or as `drive-desktop`, and that a window that was open keeps the old version until it opens again.
- When `~/.local/bin` is not in the path of the user, the install says that the commands are not found in a terminal until it is added.

## Removal

- `cargo xtask uninstall-desktop` stops the daemon and removes the installed files. The keys and the state of the computer stay, and it says where they are.
