# Transfer Journal

## Description

The durable local checkpoint of the desktop daemon and the CLI. It records every job, attempt, receipt and durable range, and it is the client's authority for what it has done.

## Technology

```
engine: SQLite
minimumVersion: 3.51.3
journalMode: WAL
synchronous: FULL
writers: One writer, with grouped checkpoints.
```

## Rules

- A state change of a job is visible to the interface only after the journal recorded it.
- Source paths, names and other local metadata in the journal are encrypted with a device-local key from the keystore, and the journal file is readable by the user only.
- The reason why a job stopped is kept without the paths and names in it. They come back when the device is unlocked; a locked device says only the kind of the problem.
- The journal never holds a private key, a recovery kit or a storage grant URL.
- A job that ended keeps no segment records, and leaves the list 30 days after its end or when the owner clears the list.
- The durability behaviour on each supported file system is covered by crash tests.
- A browser keeps session metadata in IndexedDB under the same rules, knowing that the browser can evict it.
