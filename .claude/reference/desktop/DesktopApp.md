# Desktop App

## Description

The native desktop client for dependable large transfers: a GPUI window that controls the per-user daemon, plus its CLI and the bundled recovery reader.

## Technology

```
language: Rust
ui: The gpui crate that Zed publishes, with widgets of its own. gpuikit is not used: it builds on a republication of GPUI by others, and the window shows decrypted names and previews.
firstPlatform: Linux
otherPlatforms: Open; chosen later from the desktop platform matrix.
```

## Parts

- [TransferDaemon](./TransferDaemon.md#transfer-daemon)
- [DesktopCli](./DesktopCli.md#desktop-cli)
- [ClientCore](../client/ClientCore.md#client-core)
- [RecoveryReader](../recovery/RecoveryReader.md#recovery-reader), bundled for setup checks and offline restores.

## Surfaces

- [FirstLaunch](../interface/FirstLaunch.md#first-launch), [FileBrowser](../interface/FileBrowser.md#file-browser), [TransferPanel](../interface/TransferPanel.md#transfer-panel), [SearchView](../interface/SearchView.md#search-view), [VersionHistory](../interface/VersionHistory.md#version-history), [TrashView](../interface/TrashView.md#trash-view), [DevicesView](../interface/DevicesView.md#devices-view), [StorageCopies](../interface/StorageCopies.md#storage-copies) and [SettingsView](../interface/SettingsView.md#settings-view), in the look of [Theme](../design/Theme.md#theme).

## Window

- One window, named Drive, of at least 560 by 400 pixels. Closing it quits the client, and [TransferDaemon](./TransferDaemon.md#transfer-daemon) with its transfers outlives it.
- The window holds no key. A lock drops every decrypted name, listing, preview, folder and reply that it showed.

## Startup

- The window opens on one card that says in which state the computer is. When the daemon does not answer, the card names it and offers a button that starts it. When the device is locked, the card holds the unlock passphrase and, where the daemon offers one, the unlock with the keyring. Otherwise the card is the flow of [FirstLaunch](../interface/FirstLaunch.md#first-launch).

## Watch

- The window asks the daemon for its status and its jobs once a second, asks it to look for changes from other devices every 30 seconds while a vault is open, and reads the open view again whenever the verified head changes.

## Keys

- The keys are those of [InteractionModel.keyboard](../design/InteractionModel.md#keyboard). A page of the list is fifteen items, and the Menu key or Shift+F10 opens the actions of the selection.
- The rename and new folder dialogs open with the name of the file without its extension selected.

## Message

- The message of [InteractionModel.changes](../design/InteractionModel.md#changes) stands at the foot of the window, names the last change or the reason of one that failed, and clears after 6 seconds.

## Linux

- Keys use the Secret Service of the session; transfers keep running with the window closed, and a status icon shows transfer state where the desktop supports one.
- Follows the system light or dark preference and text scale, and exposes accessibility through the platform's accessibility interface.
- File dialogs use the desktop portal.

## Installation

- The task of [Tasks](../operations/Tasks.md#tasks) builds the client and installs it for the user who runs it, with its user service and its menu entry, as [DesktopInstall](../operations/DesktopInstall.md#desktop-install) describes.

## Rules

- The GUI never holds a transfer; closing it never stops one.
- Explicit uploads and downloads only. Two-way synchronization and mounts are deferred.
