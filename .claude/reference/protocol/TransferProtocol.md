# Transfer Protocol

## Description

The operations that move ciphertext between clients and storage, on the relay of [TransferRoutes](../transfer/TransferRoutes.md#transfer-routes), under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions).

## Operations

```
startUpload:
  needs: Operation identifier, vault, geometry with the largest ciphertext lengths, and the route, which is the relay.
  returns: The [UploadSession](../transfer/UploadSession.md#upload-session), new or existing.
  errors: quotaExceeded, targetUnavailable, also for a route other than the relay, grantDenied, operationConflict, storageFull when the storage has less free space than its reserve.
putSegment:
  needs: Session, segment index, attempt and object identifiers, ciphertext length and digest, and the bytes on the relay.
  returns: The receipt after durable verification.
  errors: lengthMismatch, digestMismatch, conflictingBytes, sessionFenced, notCiphertext, attemptRetired, targetUnavailable, lengthRequired, transferBusy with retry-after.
queryReceipts:
  needs: Session and cursor.
  returns: Confirmed segments and pages of missing ranges.
putManifest:
  needs: Session and the signed manifest bytes.
  returns: A receipt that the manifest's public part matches the receipts.
  errors: signatureInvalid, bindingMismatch, missingReceipts, sessionFenced, targetUnavailable.
cancelUpload:
  needs: Session and operation identifier.
  returns: Fenced, once outstanding writes settled.
putPreview:
  needs: Session and the provisional sidecar of [MediaSidecar](../archive/MediaSidecar.md#media-sidecar) for this upload, at most 196,608 bytes.
  returns: Stored in the place of the one before.
  errors: sessionFenced, bindingMismatch, signatureInvalid, grantDenied.
dropPreview:
  needs: Session.
  returns: Deleted, also when there was none.
listPreviews:
  returns: The provisional sidecars of the open uploads of the vault, at most the 50 newest.
getUsage:
  returns: The bytes that the vault stores, the bytes that open uploads may still store, and the quota, so that a client compares a batch with the free space before it sends anything.
readRange:
  needs: Version, object identifier, an optional replica number and an optional byte range.
  returns: The whole object with 200, or the range with 206, or 416 for an invalid range. Without a replica number the service answers from the first target that has the object. The number counts from 0 in the order in which the service tries the targets that hold it, and the answer then comes from that one alone, so that a client that got damaged bytes asks for the next copy.
  errors: invalidRange, notFound, also for a replica number past the last holder, objectMissing, targetUnavailable, transferBusy.
```

## Rules

- The relay holds at most the bytes of its budget in memory. A segment takes its share before its body is read, and a read keeps its share until the client took the bytes. Who gets no share within half a minute is told to come again.
- A cancel waits for the write that already began, and a segment that comes after it writes nothing.
- A session that a revocation or a cancel fenced counts in the quota until the writes that already began have ended.
- A late putSegment of a retired attempt is rejected and never replaces the receipt of the winner.
- startUpload, putSegment, queryReceipts, putManifest, cancelUpload, putPreview and dropPreview need a current grant of the device with contribute; readRange, getUsage and listPreviews need read. A device whose grant does not hold the capability is refused with grantDenied, and a request on a session of another device is not found.
- readRange serves only an object that a visible version of the vault names.
- The write grants, the read grants and the confirmation of a direct segment belong to the direct route, which v1 does not have. [TransferRoutes](../transfer/TransferRoutes.md#transfer-routes) states what they must keep when it is built.

## Not Built Yet

- The requestReadGrant operation belongs to the direct route. It takes a version, an object identifier and a range, and returns a read grant for that object with its expiry.
