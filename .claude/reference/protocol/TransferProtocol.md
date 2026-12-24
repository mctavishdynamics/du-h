# Transfer Protocol

## Description

The operations that move ciphertext between clients and storage, on the relay and direct routes of [TransferRoutes](../transfer/TransferRoutes.md#transfer-routes), under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions).

## Operations

```
startUpload:
  needs: Operation identifier, vault, geometry with the largest ciphertext lengths, routing instruction.
  returns: The [UploadSession](../transfer/UploadSession.md#upload-session), new or existing.
  errors: quotaExceeded, targetUnavailable, grantDenied, operationConflict.
putSegment:
  needs: Session, segment index, attempt and object identifiers, ciphertext length and digest, and the bytes on the relay.
  returns: The receipt after durable verification.
  errors: lengthMismatch, digestMismatch, conflictingBytes, sessionFenced, notCiphertext, attemptRetired, targetUnavailable.
requestWriteGrant:
  needs: Session, segment index, attempt and object identifiers, length and checksum.
  returns: A grant for one staging key, with its expiry.
confirmDirect:
  needs: Session, segment index and attempt identifier.
  returns: The receipt after the service verified and promoted the bytes.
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
  needs: Version, object identifier, provider version pin and a byte range.
  returns: Ciphertext with 206, or 416 for an invalid range.
  errors: invalidRange, notFound, objectMissing, targetUnavailable.
requestReadGrant:
  needs: Version, object identifier and range.
  returns: A read grant for that object, with its expiry.
```

## Rules

- A late putSegment of a retired attempt is rejected and never replaces the receipt of the winner.
- An expired grant is renewed without a new session; the session keeps its identity.
- startUpload, putSegment, queryReceipts, putManifest and cancelUpload need a current grant of the device with contribute; readRange needs read. A device whose grant does not hold the capability is refused with grantDenied, and a request on a session of another device is not found.
- readRange serves only an object that a visible version of the vault names.
