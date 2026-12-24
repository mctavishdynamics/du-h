# Fault Matrix

## Description

The faults that the transfer, publication and recovery tests inject.

## Faults

- Kill processes before and after the object receipt, the database commit, the catalog export, the range sync and the final rename.
- Drop the response to a successful request.
- Sleep and resume, change networks, expire credentials and grants.
- Inject 429 and 503 responses, fill storage and the destination disk.
- Corrupt one segment and restore it from another replica.
- Try a stale overwrite, an unauthorized cross-user read and an old signed catalog with a missing tail.

## Corpus

- One large file, 100000 tiny files, deep Unicode paths and a mixed media collection.

## Status

- The automated tests inject these faults except three. No test yet answers a transfer with 429, fills a storage target or fills the destination disk.
- The corpus has not run. The largest vault that the tests build holds a few hundred files.

## Soak

An interrupted 1 TiB round trip runs only after disk, traffic and cost budgets are checked. At 100 Mbit/s one direction takes at least 24.4 hours. It has not run.

## Kill Points

- A test names, in the environment of a process, the kill points that it arms. The process ends at once when it reaches an armed point, as a killed process does. Production arms none.
