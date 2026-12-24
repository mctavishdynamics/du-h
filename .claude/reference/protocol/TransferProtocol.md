# Transfer Protocol

## Description

The operations that move ciphertext between clients and storage, on the routes of [TransferRoutes](../transfer/TransferRoutes.md#transfer-routes), under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions).

## Operations

```
startUpload:
  needs: Operation identifier, vault, geometry with the largest ciphertext lengths, routing instruction. In v1 the instruction names the relay.
  returns: The [UploadSession](../transfer/UploadSession.md#upload-session), new or existing.
  errors: quotaExceeded, targetUnavailable for a route other than the relay, grantDenied, operationConflict.
putSegment:
  needs: Session, segment index, attempt and object identifiers, ciphertext length and digest, and the bytes.
  returns: The receipt after durable verification.
  errors: lengthMismatch, digestMismatch, conflictingBytes, sessionFenced, notCiphertext, attemptRetired, targetUnavailable.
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
readRange:
  needs: Version, object identifier, an optional replica number and an optional byte range.
  returns: The whole object with 200, or the range with 206, or 416 for an invalid range. The replica number counts from 0 in the order in which the service tries its targets, and the answer then comes from that holder alone. Without a number the service answers from the first target that has the object.
  errors: invalidRange, notFound, also for a replica number past the last holder, objectMissing, targetUnavailable.
```

## Rules

- A late putSegment of a retired attempt is rejected and never replaces the receipt of the winner.
- The clients of v1 read whole objects and seek in the bytes that they verified. The range stays for a reader that needs it.
- startUpload, putSegment, queryReceipts, putManifest and cancelUpload need a current grant of the device with contribute; readRange needs read. A device whose grant does not hold the capability is refused with grantDenied, and a request on a session of another device is not found.
- readRange serves only an object that a visible version of the vault names.
- The write grants, the read grants and the confirmation of a direct segment belong to the direct route, which v1 does not have. [TransferRoutes](../transfer/TransferRoutes.md#transfer-routes) states what they must keep when it is built.
