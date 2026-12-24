# Storage Adapter

## Description

The small internal interface of the service to every storage target, built on the Apache object_store crate for S3 and local files.

## Operations

```
writeNew: Writes an object under a new key. A key that already holds the same bytes is a success and reports the object as existing; a key that holds other bytes is a conflict. Where the provider cannot refuse an existing key, the adapter checks first and, after an uncertain result, compares the stored object by length and digest.
stat: Returns length, provider version and checksum where available.
rangeRead: Reads a byte range of an exact object version.
readBack: Reads a whole object of at most a given length, for verification by read back. A key that holds more bytes than the length is a conflict and is not the expected object.
listForRecovery: Lists a prefix page by page. A prefix ends at a directory boundary, the keys below it come in order, and a page starts after the last key of the previous one. A server-local target lists only files, and it omits an entry whose name starts with a dot, as a server-local source of [VaultReading](../archive/VaultReading.md#vault-reading) does.
deleteExactReplica: Deletes one object at one locator and provider version, only for an executed deletion plan.
```

## Target

The adapter names the identifier of its target, its kind, which is S3-compatible or server-local, and its location hint: the root directory, or the bucket and the prefix.

## Local Disk

A server-local target writes a temporary file in the same directory, syncs it, renames it into place, and syncs the directory. These steps are implemented and fault-tested explicitly. An exact deletion removes the file and syncs its directory.

## Rules

- No other storage operation exists. Nothing overwrites a published object.
- Objects carry no user metadata, tags or meaningful content types.
