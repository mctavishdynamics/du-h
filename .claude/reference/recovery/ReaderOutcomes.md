# Reader Outcomes

## Description

The distinct outcomes and the summary of the reader, so that a person and a script can tell a complete restore from an incomplete or ambiguous one.

## Exit Codes

```
complete: 0
usage: 2
wrongKey: 10
insufficientAccess: 11
unsupportedFormat: 12
missingObjects: 20
missingRevision: 21
damagedCiphertext: 22
conflictingHistories: 23
incompleteRestore: 30
destinationProblem: 31
```

## Meanings

```
usage: The command line cannot be used, a file that it names cannot be read, or a named vault path does not exist.
wrongKey: The kit does not open this vault or this recovery epoch, or the kit is damaged or mistyped.
insufficientAccess: A source cannot be listed, or an object could not be read because of the network or a permission and no other source holds a good copy. The object may be intact, so the message says to run the command again and never calls it damaged.
unsupportedFormat: A record needs a newer reader; the message names the version.
missingObjects: Objects referenced by selected versions, or the bootstrap object, exist in no source.
missingRevision: A gap in the history between the bootstrap and the latest record found. A revision record whose signature fails still names its number, so a damaged newest revision is a gap.
damagedCiphertext: Objects exist but fail authentication in every source, or a record that recovery needs cannot be parsed or verified and no other source holds a good one under the same key. Snapshots, inventories, sidecars and stored checkpoints never change the exit code.
conflictingHistories: A fork without a continuation, or roots that disagree.
incompleteRestore: Some entries were skipped by policy or failed; others succeeded.
destinationProblem: The output cannot be written, such as a full disk, a denied permission or a path too long.
```

## Summary

- The number of catalog operations that broke a rule and were skipped.
- Recovered versions and bytes, missing objects, entries that were not restored, damaged replicas, skipped collisions, mapped names, the latest visible verified revision with its freshness basis, and the verification outcome.
- When several outcomes apply, the exit code is the first in the list above that applies, and the summary lists all of them.

## Level

The numeric codes are author defaults that freeze with the first reader release.
