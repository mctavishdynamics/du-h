# Storage Adapter

## Description

The small internal interface of the service to every storage target, built on the Apache object_store crate for S3 and local files.

## Operations

```
writeNew: Writes an object under a new key. Where the provider cannot refuse an existing key, the adapter checks first and, after an uncertain result, compares the stored object by length and digest.
stat: Returns length, provider version and checksum where available.
rangeRead: Reads a byte range of an exact object version.
listForRecovery: Lists a prefix page by page.
deleteExactReplica: Deletes one object at one locator and provider version, only for an executed deletion plan.
```

## Local Disk

A server-local target writes a temporary file in the same directory, syncs it, renames it into place, and syncs the directory. These steps are implemented and fault-tested explicitly.

## Rules

- No other storage operation exists. Nothing overwrites a published object.
- Objects carry no user metadata, tags or meaningful content types.
