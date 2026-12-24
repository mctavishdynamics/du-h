# Installed Desktop

## Description

The entries that the operating system of the user reads after the desktop client is installed: the user service that runs the daemon and the menu entry that opens the window.

## Unit

- A user service of systemd named `drive-daemon`, described as the keys and transfers of the user, and enabled for the default target of the user so that it starts with the session.
- It runs the installed command `drive` with the command `daemon`.
- It restarts the daemon 2 seconds after a failure, and not when the daemon ends normally.
- The daemon that it runs takes no new privilege and changes no personality, and it writes no core dump, because keys and plaintext must never reach one. The files that it makes are readable and writable by the user alone.

## Menu Entry

- An application entry named `Drive`, described as `Your encrypted files`, in the network and file transfer categories, which opens no terminal and has one main window.
- Its command is the installed window program, with the installed icon, and the entry states the class of the window so that the desktop can group it.
