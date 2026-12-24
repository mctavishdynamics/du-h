# Database Operations

## Description

How PostgreSQL, the live coordinator, is migrated, backed up and restored, and why its loss never touches content recovery.

## Role

PostgreSQL holds the opaque authorization index, quota accounting, transfer receipts, reservations, publication rows, export and maintenance jobs, and leases, as [ServiceSchema](../service/ServiceSchema.md#service-schema) lists.

## Backups

- Base backups with continuous WAL archiving, encrypted, with keys kept apart from application secrets.
- The server holds only the public key that backups are encrypted for. The private key is needed for a restore alone, and the restore keeps it in memory.
- A backup has its name only when it is whole. A gap in the log is noticed and closed by a new base backup, and the state of the backups is visible as a health state.
- A backup can go to a second place, encrypted before it leaves the server. Without one, the operator is told that a lost disk takes the backups too.
- The log that arrives on the server stays there until it is encrypted, apart from the encrypted backups, and a restore on that server reads what has not been encrypted yet.
- The newest 7 base backups are kept, with the log that only they needed. A base backup that is dropped is dropped at the second place too.
- After a restore the chain begins again: the log of the old server is dropped, and a new base backup follows at once because the restored database is on a new timeline.
- An operational restore returns accounts, sessions history and jobs. Content recovery never needs it.

## Restore Test

- After each base backup the server restores it by itself: it fetches the files from the second place where there is one, decrypts them, starts a throwaway database from them, plays the log to its end, reads every row and looks for a mark that was written after the base backup.
- Where there is a second place, the test copies the new backup there and fetches it back, so a second place that does not take the backup fails the test.
- The private key of the owner is never on the server. For the test, the files of this backup are also encrypted for a key that is made before the backup, exists only in memory and is gone after the test.
- The test never touches the live database beyond its mark and its result, and its copy is deleted at the end, also after a failure.
- The owner gets an alert when the test fails, and when none has passed for two days.
- It cannot show that the owner still has the private key. The guide says how to try the key itself.

## Restore

- The operator restores everything that was backed up or the state at a time. The key must open the backup before the present database is touched, and the replaced database is kept.
- A restore refuses to run while the database still runs.
- A server that holds no backup of its own takes them from the second place before it restores.
- The restored database takes the database password that the deployment has now, because the backup may be older than it.
- After a restore the service fences old workers and leases and reconciles authenticated heads from storage before it accepts writes or destructive maintenance, as [HistoryContinuation](../publication/HistoryContinuation.md#history-continuation) describes.

## Migrations

- Schema migrations run forward only, in a transaction where possible, and the service refuses to start on a schema it does not know.
