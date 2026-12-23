# Database Operations

## Description

How PostgreSQL, the live coordinator, is migrated, backed up and restored, and why its loss never touches content recovery.

## Role

PostgreSQL holds the opaque authorization index, quota ledger, transfer receipts, reservations, publication rows, export and maintenance jobs, and leases.

## Backups

- Base backups with continuous WAL archiving, encrypted, with keys kept apart from application secrets.
- The server holds only the public key that backups are encrypted for. The private key is needed for a restore alone, and the restore keeps it in memory.
- A backup has its name only when it is whole. A gap in the log is noticed and closed by a new base backup, and the state of the backups is visible as a health state.
- A backup can go to a second place, encrypted before it leaves the server. Without one, the operator is told that a lost disk takes the backups too.
- An operational restore returns accounts, sessions history and jobs. Content recovery never needs it.

## Restore Test

- After each base backup the server restores it by itself: it fetches the files from the second place where there is one, decrypts them, starts a throwaway database from them, plays the log to its end, reads every row and looks for a mark that was written after the base backup.
- The private key of the owner is never on the server. For the test, the files of this backup are also encrypted for a key that is made before the backup, exists only in memory and is gone after the test.
- The test never touches the live database beyond its mark and its result, and its copy is deleted at the end, also after a failure.
- The owner gets an alert when the test fails, and when none has passed for two days.
- It cannot show that the owner still has the private key. The guide says how to try the key itself.

## Restore

- The operator restores everything that was backed up or the state at a time. The key must open the backup before the present database is touched, and the replaced database is kept.
- After a restore the service fences old workers and leases and reconciles authenticated heads from storage before it accepts writes or destructive maintenance, as [HistoryContinuation](../publication/HistoryContinuation.md#history-continuation) describes.

## Migrations

- Schema migrations run forward only, in a transaction where possible, and the service refuses to start on a schema it does not know.
