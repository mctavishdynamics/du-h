# Source Consistency

## Description

How an upload detects that its source changed, including an edit that keeps the length, so that no version mixes two generations of a file.

## Fingerprint

The file identity, as device and inode on Linux, the size, the modification time and the change time with full precision, recorded when the job is queued.

## Rules

- The client compares the fingerprint before and after reading each segment and before publishing.
- After a restart, the client reads the confirmed part again and compares each segment's plaintext digest with the journal. Any difference means the source changed.
- Where the file system offers an immutable snapshot that the user can create without extra privileges, the client reads from the snapshot and the fingerprint checks only guard the snapshot.
- A changed source blocks the job with the reason source changed and the action restart as a new version, which starts a new version from the current file. It never combines segments of two generations.
- Other jobs of the batch continue.
- Without a snapshot, a file that changes while it is read can only be detected, not captured at a point in time. The transfer details say whether a snapshot was used.
