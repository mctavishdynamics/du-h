# Transfer Protocol

## Description

The operations that move ciphertext between clients and storage, on the relay of [TransferRoutes](../transfer/TransferRoutes.md#transfer-routes), under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions).

## Operations

```
startUpload:
  needs: Operation identifier, vault, geometry with the largest ciphertext lengths, and the route, which is the relay.
  returns: The [UploadSession](../transfer/UploadSession.md#upload-session), new or existing.
  errors: quotaExceeded, targetUnavailable, grantDenied, storageFull when the storage has less free space than its reserve.
putSegment:
  needs: Session, segment index, attempt and object identifiers, ciphertext length and digest, and the bytes on the relay.
  returns: The receipt after durable verification.
  errors: lengthMismatch, digestMismatch, conflictingBytes, sessionFenced, lengthRequired, transferBusy with retry-after.
queryReceipts:
  needs: Session and cursor.
  returns: Confirmed segments and pages of missing ranges.
putManifest:
  needs: Session and the signed manifest bytes.
  returns: A receipt that the manifest's public part matches the receipts.
cancelUpload:
  needs: Session and operation identifier.
  returns: Fenced, once outstanding writes settled.
getUsage:
  returns: The bytes that the vault stores, the bytes that open uploads may still store, and the quota, so that a client compares a batch with the free space before it sends anything.
readRange:
  needs: Version, object identifier, provider version pin and a byte range.
  returns: Ciphertext with 206, or 416 for an invalid range.
requestReadGrant:
  needs: Version, object identifier and range.
  returns: A read grant for that object, with its expiry.
```

## Rules

- The relay holds at most the bytes of its budget in memory. A segment takes its share before its body is read, and a read keeps its share until the client took the bytes. Who gets no share within half a minute is told to come again.
- A cancel waits for the write that already began, and a segment that comes after it writes nothing.
- A late putSegment of a retired attempt is rejected and never replaces the receipt of the winner.
- An expired grant is renewed without a new session; the session keeps its identity.
