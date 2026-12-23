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
- Segments are sealed and signed in the worker and sent beside it, so that browsing goes on during a transfer.
- The player and downloads read verified plaintext through a service worker of the same origin, one authenticated segment at a time. A download is also compared with the whole-file digest.
- A browser cannot reach storage without the service, so it never shows independent recovery or a backup as its own finding; it says what the service reports and which device confirmed it.
- The service can deliver the client and tells it the identity provider; sign-in uses the authorization code flow with PKCE in the page.
- Delivery follows [EndpointTrust](../trust/EndpointTrust.md#endpoint-trust).
- Its limits are those of [BrowserLimits](./BrowserLimits.md#browser-limits).
- The layout responds from phone width to large screens.
