# Storage Adapter

## Description

The small internal interface of the service to every storage target, built on the Apache object_store crate for S3 and on the standard library for local files.

## Operations

```
writeNew: Writes an object under a new key. A key that already holds the same bytes is a success and reports the object as existing; a key that holds other bytes is a conflict. Where the provider cannot refuse an existing key, the adapter checks first and, after an uncertain result, compares the stored object by length and digest.
stat: Returns the length, and the provider version where there is one.
rangeRead: Reads a byte range of an exact object version.
readBack: Reads a whole object of at most a given length, for verification by read back. A key that holds more bytes than the length is a conflict and is not the expected object.
listForRecovery: Lists a prefix page by page. The keys come in order, and a page starts after the last key of the previous one. A server-local target lists only files, and it omits an entry whose name starts with a dot, as the readers do.
deleteExactReplica: Deletes one object at one locator. It serves the execution of a deletion plan, the cleanup of staging, the drop of derivatives, and the check of a target, which removes what a finished plan covers. Where a target has separate deletion credentials, this operation alone uses them.
replaceDamaged: Puts bytes that match the digest in the place of an object that a check found damaged, in one step.
probe: Tells whether the target answers and is the one that it should be.
space: Returns the size and the free space, where the target knows them.
sweep: Removes the temporary files that an interrupted write left.
```

## Local Disk

A server-local target writes a temporary file in the same directory, syncs it, links it into place under its key, removes the temporary name and syncs the directory. The link fails when the key exists, so that nothing replaces an object by accident; the adapter then compares the bytes. These steps are implemented and fault-tested explicitly.

## Rules

- No other storage operation exists. Nothing overwrites a published object whose bytes are right.
- Every verification is a read back of the object against its length and digest. No checksum of a provider counts.
- Objects carry no user metadata, tags or meaningful content types.
