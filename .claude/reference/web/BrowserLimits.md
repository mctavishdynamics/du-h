# Browser Limits

## Description

What a browser cannot promise, what the user sees when it fails, and how a transfer moves to the desktop.

## Limits

- Transfers pause when the tab closes, the browser exits, suspends the tab or evicts its storage. The transfer panel says so before a large upload starts.
- File handles do not survive a reload. A session kept in IndexedDB asks the user to select the same file again, and the client checks size, modification time and the confirmed segments' digests before resuming.
- Renewed permission may be needed to read a file again.
- Codecs and containers vary; unsupported media uploads still complete and wait for a capable device.
- Memory is limited; buffers and decoded media have strict budgets, and under pressure the client lowers concurrency and drops caches first.
- A browser seals segments of 8 MiB, smaller than a desktop, because it holds several in memory at once. The size is an author default.
- Browser storage is never the only copy of a key.

## Handoff

- The web client offers Continue on desktop for an upload or download. It passes an authorized transfer identifier through the service to the user's desktop daemon, which asks the user to confirm and to select the source, revalidates it, and continues with the same session and receipts.
