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
- The daemon that the window starts belongs to the session and not to the
- window: whatever ends the window leaves it running.
- One window runs for a user. A second start brings it to the front. It keeps its size, its view and its order for the next start, and none of the names in it.
- A daemon that is silent for up to five seconds, as during an update, takes nothing away. After a longer silence or a lock the window returns to the folder that was open.
- A daemon that hangs keeps the page too: the window says that it does not answer and offers to start it again.
- The window keeps at most 256 small and 8 large pictures. It asks for four at a time, only for those in view, and again later for one that was not ready.
- Explicit uploads and downloads only. Two-way synchronization and mounts are deferred.
