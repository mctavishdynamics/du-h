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

- [FirstLaunch](../interface/FirstLaunch.md#first-launch), [FileBrowser](../interface/FileBrowser.md#file-browser), [TransferPanel](../interface/TransferPanel.md#transfer-panel), [SearchView](../interface/SearchView.md#search-view), [VersionHistory](../interface/VersionHistory.md#version-history), [TrashView](../interface/TrashView.md#trash-view), [DevicesView](../interface/DevicesView.md#devices-view) and [SettingsView](../interface/SettingsView.md#settings-view), in the look of [Theme](../design/Theme.md#theme).

## Help

A Help link beside the settings, and on every page before the vault opens, leads to the guide for the owner in a tab of its own. That page is made from the guide in the repository at the build. It has no script, needs no sign-in, and has the look of [Theme](../design/Theme.md#theme).

## Rules

- The program files are served compressed. Files whose name holds their digest are kept by the browser for good; the page itself is always asked for again. An address that names no file gives the page, but a download that the server lacks is an error.
- No background request blocks the core: the refresh first asks for the head beside it, and only a changed head makes the core read and verify the new revisions.
- Uploads read browser File slices and use the same session protocol over HTTPS; session metadata lives in IndexedDB.
- A request that has no answer for 3 seconds shows that the service is slow; after 30 seconds without an answer it counts as unreachable. A request that moves data ends only after a minute of silence, and then runs again. A slow part of a download or a playback keeps its reader waiting for as long as it moves.
- Small files that are ready at nearly the same time are published in one signed revision; a name that is taken leaves out its own file only.
- The page can be installed on a phone or a computer. It keeps no program files for use without the service.
- While uploads run, the page reads the open folder again at most once a second, and everything else every ten.
- Cryptography and media work run in dedicated workers, off the main thread, so input stays responsive.
- Segments are sealed and signed in the worker and sent beside it, so that browsing goes on during a transfer.
- The player and downloads read verified plaintext through a service worker of the same origin, one authenticated segment at a time. A download is also compared with the whole-file digest.
- A browser cannot reach storage without the service, so it never shows independent recovery or a backup as its own finding; it says what the service reports and which device confirmed it.
- The service signs the browser in at the identity provider and keeps the session of [AccessControl](../trust/AccessControl.md#access-control) in the cookie. The page never receives a token of the account. A sign-in that fails returns to the page with its reason, which the page shows once and then clears from the address.
- The page asks the service for the head again every half minute while it is visible, when it becomes visible again and when the network returns.
- On first launch the page proposes a name for this device, taken from its own browser and operating system.
- A browser whose removal the signed history proves deletes its keys, the kept vault, the previews and the notes of its uploads at once, and says that an owner device removed it. A refusal of the service without that proof deletes nothing. A tab that keeps nothing only locks.
- Delivery follows [EndpointTrust](../trust/EndpointTrust.md#endpoint-trust).
- Its limits are those of [BrowserLimits](./BrowserLimits.md#browser-limits).
- The page reaches the core only through [BrowserCore](./BrowserCore.md#browser-core), which [BrowserLoader](./BrowserLoader.md#browser-loader) loads into a dedicated worker.
- The layout responds from phone width to large screens.
