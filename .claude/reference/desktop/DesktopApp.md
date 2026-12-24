# Desktop App

## Description

The native desktop client for dependable large transfers: a GPUI window that controls the per-user daemon, plus its CLI and the bundled recovery reader.

## Technology

```
language: Rust
ui: The gpui crate that Zed publishes, with widgets of its own. gpuikit is not used: it builds on a republication of GPUI by others, and the window shows decrypted names and previews.
firstPlatform: Linux
otherPlatforms: macOS and Windows, as [DesktopPlatforms](./DesktopPlatforms.md#desktop-platforms) describes.
```

## Parts

- [TransferDaemon](./TransferDaemon.md#transfer-daemon)
- [DesktopPlatforms](./DesktopPlatforms.md#desktop-platforms)
- [DesktopCli](./DesktopCli.md#desktop-cli)
- [VaultMount](./VaultMount.md#vault-mount)
- [FolderSync](./FolderSync.md#folder-sync)
- [ClientCore](../client/ClientCore.md#client-core)
- [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader), bundled for setup checks and offline restores.

## Surfaces

- [FirstLaunch](../interface/FirstLaunch.md#first-launch), [FileBrowser](../interface/FileBrowser.md#file-browser), [TransferPanel](../interface/TransferPanel.md#transfer-panel), [SearchView](../interface/SearchView.md#search-view), [VersionHistory](../interface/VersionHistory.md#version-history), [TrashView](../interface/TrashView.md#trash-view), [DevicesView](../interface/DevicesView.md#devices-view), [StorageCopies](../interface/StorageCopies.md#storage-copies) and [SettingsView](../interface/SettingsView.md#settings-view), in the look of [Theme](../design/Theme.md#theme).

## Installation

[InstalledDesktop](./InstalledDesktop.md#installed-desktop)

## Window

- One window, named Drive, of at least 560 by 400 pixels. Closing it quits the client, and [TransferDaemon](./TransferDaemon.md#transfer-daemon) with its transfers outlives it.

## Startup

- The window opens on one card that says in which state the computer is. When the daemon does not answer, the card says so and offers a button that starts it. When the device is locked, the card holds the unlock passphrase and, where the daemon offers one, the unlock with the keyring. Otherwise the card is the flow of [FirstLaunch](../interface/FirstLaunch.md#first-launch).

## Watch

- The window asks the daemon for its status and its jobs once a second while somebody uses it or something moves, and every 5 seconds otherwise. It asks the daemon to look for changes from other devices every 30 seconds while a vault is open, and reads the open view again whenever the verified head changes.
- It also listens to the events of [DaemonIpc](../protocol/DaemonIpc.md#daemon-ipc), and asks at once when one comes.

## Keys

- A page of the list is fifteen items, and the Menu key or Shift+F10 opens the actions of the selection.
- The rename dialog opens with the name of the file without its extension selected.
- The control that the keyboard is on has a ring of two pixels at its edge, in the accent colour.

## Message

- A message at the foot of the window names the last change. It clears after 6 seconds, or after 12 when it offers Undo, and stays while the pointer is on it. The reason of a change that failed stays until it is closed.

## Linux

- Keys use the Secret Service of the session; transfers keep running with the window closed.
- The daemon tells the desktop session when a transfer needs the person or failed, and when a batch that took more than a minute is
- complete: one notice for a batch and state. A click opens the
- transfers, in the window that runs already if there is one, and after the unlock when it is locked. A notice names no file while the device is locked.
- Follows the system light or dark preference and text scale, and exposes accessibility through the platform's accessibility interface.
- Ctrl with plus, minus and zero makes everything larger, smaller and as at first, up to twice the size, and the window keeps it.
- File dialogs use the desktop portal.

## Rules

- The GUI never holds a transfer; closing it never stops one.
- An open dialog or menu takes every key. Tab stays inside it, no key changes what is behind it, and the focus returns to where it was when it closes. One dialog shows at a time, and what needs attention meanwhile is asked afterwards.
- An answer reaches only the dialog or the page that asked. After a lock no earlier answer counts, and an older reading never replaces a newer one.
- Lock empties the window at once: names, text in fields, messages and pictures with their decoded form. A lock that failed is said.
- While the history of the vault needs a decision of the owner, the window shows that decision and nothing of the vault. It names both ends with their revisions, devices, times and names, and the owner types the words that confirm it. A device that owns nothing shows the numbers to give to an owner device.
- The daemon that the window starts belongs to the session and not to the window: whatever ends the window leaves it running.
- One window runs for a user. A second start brings it to the front. It keeps its size, its view and its order for the next start, and none of the names in it.
- A daemon that is silent for up to five seconds, as during an update, takes nothing away. After a longer silence or a lock the window returns to the folder that was open.
- A daemon that hangs keeps the page too: the window says that it does not answer and offers to start it again.
- The window keeps at most 256 small and 8 large pictures. It asks for four at a time, only for those in view, and again later for one that was not ready.
- Files move by explicit uploads and downloads, through the [VaultMount](./VaultMount.md#vault-mount), and by [FolderSync](./FolderSync.md#folder-sync) in the folders that the person chose.
