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

- The program files are served compressed. Files whose name holds their digest are kept by the browser for good; the page itself is always asked for again, and an address that names no program file gives the page.
- No background request blocks the core: the refresh first asks for the head beside it, and only a changed head makes the core read and verify the new revisions.
- Uploads read browser File slices and use the same session protocol over HTTPS; session metadata lives in IndexedDB.
- Cryptography and media work run in dedicated workers, off the main thread, so input stays responsive.
- Segments are sealed and signed in the worker and sent beside it, so that browsing goes on during a transfer.
- The player and downloads read verified plaintext through a service worker of the same origin, one authenticated segment at a time. A download is also compared with the whole-file digest.
- A browser cannot reach storage without the service, so it never shows independent recovery or a backup as its own finding; it says what the service reports and which device confirmed it.
- The service signs the browser in at the identity provider and keeps the session of [AccessControl](../trust/AccessControl.md#access-control) in the cookie. The page never receives a token of the account. A sign-in that fails returns to the page with its reason, which the page shows once and then clears from the address.
- The page asks the service for the head again every half minute while it is visible, when it becomes visible again and when the network returns.
- On first launch the page proposes a name for this device, taken from its own browser and operating system.
- Delivery follows [EndpointTrust](../trust/EndpointTrust.md#endpoint-trust).
- Its limits are those of [BrowserLimits](./BrowserLimits.md#browser-limits).
- The page reaches the core only through [BrowserCore](./BrowserCore.md#browser-core), which [BrowserLoader](./BrowserLoader.md#browser-loader) loads into a dedicated worker.
- A browser can also create and write a vault with no service at all, through [BrowserWriter](./BrowserWriter.md#browser-writer).
- The layout responds from phone width to large screens.
