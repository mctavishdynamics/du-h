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

- [FirstLaunch](../interface/FirstLaunch.md#first-launch), [FileBrowser](../interface/FileBrowser.md#file-browser), [TransferPanel](../interface/TransferPanel.md#transfer-panel), [SearchView](../interface/SearchView.md#search-view), [VersionHistory](../interface/VersionHistory.md#version-history), [TrashView](../interface/TrashView.md#trash-view), [DevicesView](../interface/DevicesView.md#devices-view) and [SettingsView](../interface/SettingsView.md#settings-view), in the look of [Theme](../design/Theme.md#theme).

## Linux

- Keys use the Secret Service of the session; transfers keep running with the window closed, and a status icon shows transfer state where the desktop supports one.
- Follows the system light or dark preference and text scale, and exposes accessibility through the platform's accessibility interface.
- File dialogs use the desktop portal.

## Rules

- The GUI never holds a transfer; closing it never stops one.
- Explicit uploads and downloads only. Two-way synchronization and mounts are deferred.
