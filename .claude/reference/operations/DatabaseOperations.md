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
- The backups of a database are never written over by another one. Each place holds the identity of its database, and a new, empty server that finds the backups of another database copies nothing there and shows that its backups do not work.
- The log that arrives on the server stays there until it is encrypted, apart from the encrypted backups.
- The newest 7 base backups are kept, unless the operator sets another number, with the log that only they need. A base backup that is dropped is dropped at the second place too.
- The state of the backups is in the database too, and the owner gets an alert when they are switched off or stood still for a day.
- Where the deployment brings its sign-in provider, that provider is backed up once a day in the same way, to the same places, and can be put back on its own. A provider without a user makes no backup, so that an empty one never replaces the lost one.
- An operational restore returns accounts, sessions history and jobs. Content recovery never needs it.

## Restore Test

- After each base backup the server restores it by itself: it fetches the files from the second place where there is one, decrypts them, starts a throwaway database from them, plays the log to its end, reads every row and looks for a mark that was written after the base backup.
- Where there is a second place, the test copies the new backup there and fetches it back, so a second place that does not take the backup fails the test.
- The private key of the owner is never on the server. For the test, the files of this backup are also encrypted for a key that is made before the backup, exists only in memory and is gone after the test.
- The test never touches the live database beyond its mark and its result, and its copy is deleted at the end, also after a failure.
- The owner gets an alert when the test fails, and when none has passed for two days.
- It cannot show that the owner still has the private key. The guide says how to try the key itself.

## Restore

- The operator restores everything that was backed up or the state at a time. The key must open the backup before anything stops, and the replaced database is kept.
- The second place counts more than the server: when the server holds the backups of another database, such as the empty one of a new server, these are kept apart and the second place is restored. The restore says which backup it takes, and from where.
- A restore that fails before it changed anything leaves the drive running. One that fails later leaves it stopped, and names the way back to the database from before.
- The restored database takes the database password that the deployment has now, because the backup may be older than it.
- A lost server is prepared with its images and files without starting anything, so that the restore comes first.
- After a restore the service fences old workers and leases and reconciles authenticated heads from storage before it accepts writes or destructive maintenance, as [HistoryContinuation](../publication/HistoryContinuation.md#history-continuation) describes.

## Repair

- When the database and its backups are gone, the operator starts the service on an empty one and adopts each vault from storage for an account. The vault is verified from its bootstrap record on, and one that the database knows is refused. Devices keep working, since their grants are in the signed history.
- An account is the issuer and the subject of the sign-in provider. When the provider is lost or gets another address, the operator moves the vaults to the new account. The web sessions of the old one end in the same transaction.

## Housekeeping

- Web sessions that ended, and pairings that were never approved and reservations that expired 30 days ago, are deleted. Revisions, their operations and approved pairings stay.

## Migrations

- Schema migrations run forward only, in a transaction where possible, and the service refuses to start on a schema it cannot work with.
- The database keeps two numbers: the version of its schema, and the oldest version whose service can work with it. New tables and columns that an older service may leave alone keep the second number. A change that makes an older service fail or write wrongly raises it.
- Such a change is a numbered step that runs once and never changes after it shipped. A step raises the version only when an older service cannot work with it.
- An update compares these numbers before it stops anything. When the version before could not run afterwards, the update asks for a clear yes and names the time to restore for a return.
- A return to the version before says whether it worked. When neither version runs, the operator reads that the drive is down and what to try next.
