# Web App

## Description

The browser client: a fast file manager that works without any native helper, encrypting and decrypting in the browser.

## Technology

```
language: TypeScript
framework: SolidJS
components: Zag.js for selection, keyboard navigation, dialogs, menus and file picking
build: Vite
core: [ClientCore](../client/ClientCore.md#client-core) built to WebAssembly, in workers
```

## Surfaces

- [FirstLaunch](../interface/FirstLaunch.md#first-launch), [FileBrowser](../interface/FileBrowser.md#file-browser), [TransferPanel](../interface/TransferPanel.md#transfer-panel), [SearchView](../interface/SearchView.md#search-view), [VersionHistory](../interface/VersionHistory.md#version-history), [TrashView](../interface/TrashView.md#trash-view), [DevicesView](../interface/DevicesView.md#devices-view), [SettingsView](../interface/SettingsView.md#settings-view) and [OwnerConsole](../interface/OwnerConsole.md#owner-console), in the look of [Theme](../design/Theme.md#theme).

## Rules

- Uploads read browser File slices and use the same session protocol over HTTPS; session metadata lives in IndexedDB.
- Cryptography and media work run in dedicated workers, off the main thread, so input stays responsive.
- Delivery follows [EndpointTrust](../trust/EndpointTrust.md#endpoint-trust).
- Its limits are those of [BrowserLimits](./BrowserLimits.md#browser-limits).
- The layout responds from phone width to large screens.
