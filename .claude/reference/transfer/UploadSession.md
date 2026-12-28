# Upload Session

## Description

The service side of one upload: its durable checkpoint of attempts and receipts, which is authoritative for what storage holds.

## Fields

```
sessionId: Random identifier.
operationId: The client operation identifier. Starting a session twice with it returns the same session.
vaultId: The vault.
deviceId: The device that owns the session. Those of a [RemoteDownload](./RemoteDownload.md#remote-download) pass to the device that finishes it.
geometry: Segment count and the largest ciphertext length of each segment, which the client may extend for the last segment only. The exact length and digest come with each segment, because the age header of every encryption operation has a random length.
attempts: For each segment index, its attempts, each with an object identifier.
receipts: For each confirmed segment, the winning attempt, the object identifier, the ciphertext length and digest, the target and the time of verification.
lastActivity: The time of the last request.
```

## Rules

- A receipt is written only after the service verified the exact winning
- ciphertext: its length and digest through a read back. An ETag is
- opaque.
- A repeated write of an already confirmed segment returns its receipt. Different bytes for a confirmed index are rejected.
- A segment body is a segment record of age ciphertext and carries no signature. Any other body is refused.
- A session reserves the sum of the bounds of its geometry against the quota of the vault, and the confirmed segments of the vault count by their ciphertext length. A start that does not fit is refused with quotaExceeded.
- Receipts are queried by pages of missing ranges, so a client learns what to send without listing every segment.
- A manifest is stored under a new key and read back before its receipt. It counts only when it names the vault of the session, is signed by the device of the session while that device holds contribute, has one segment for each part of the geometry, and matches every receipt. A refusal names the segments that have no receipt.
- A manifest that is already stored answers with its receipt again, also when its session is fenced.
- A session expires after the paused upload grace of [TransferDefaults](./TransferDefaults.md#transfer-defaults) without activity. A paused job shows the date. Expiry releases the reservation of capacity and marks its objects for staging cleanup.
- The quota of a vault counts stored ciphertext once, plus what the unconfirmed segments of open sessions may still store. A session ends when its version is visible. What a purge or the staging cleanup deletes leaves the quota.
- A cancel fences the session, and a revocation fences every session of the removed device: no new attempt is accepted, and outstanding writes settle before capacity is released.
- Receipts survive a change of route; they name objects, not routes.
