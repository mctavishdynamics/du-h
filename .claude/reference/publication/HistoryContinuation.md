# History Continuation

## Description

How a legitimate recovery of the service, a lost tail of history or a fork continues as a new signed forward event, instead of moving a head back.

## Service Restore

- After the operator restores PostgreSQL from a backup, the service reads the authenticated heads of every recovery root, and indexes every valid exported revision beyond its database before it accepts writes or destructive maintenance.
- At each start the service looks for a restore. When the database is on a new timeline, or storage held a revision that the database lacked, it fences the old workers, leases and reservations. An ordinary start leaves leases to their own expiry and frees the leases of exports. A restore that shows neither sign is not detected, and its old leases and reservations end by their own expiry.
- A recovery root other than the first that does not answer is reported and skipped while the first target holds the visible head of the database, and the export writes it what it lacks when it answers. The first target must answer, and otherwise the service does not start.
- The service takes in a stored revision by the same checks as a commit, with its manifests, records and previews. An upload that was open at the backup and finished after it is never treated as abandoned.
- A snapshot or a head checkpoint is taken in only when its signer still holds manage at the present head and it names a revision that the history holds with that digest. A derivative is taken in only when its signer still holds read and derive and its source manifest is stored.
- A segment object of a taken-in manifest that no target holds is recorded as absent, so a later target check neither reports it nor writes it again.
- Two valid stored revisions with the same number are a fork. The service does not choose and does not start until the owner resolved it.
- A vault that only storage knows has no account in the database. The service names it to the operator and does not guess an account.
- When storage holds every revision that clients saw, nothing more happens and no client sees a difference.

## Lost Tail

- When no root holds revisions that a client verified, that client shows the security warning of a smaller head and lists the versions it knows were committed after the available head.
- The owner can wait for the operator, or declare a continuation on an owner device: a [CatalogRevision](../archive/CatalogRevision.md#catalog-revision) on the available head whose continuation field names the lost head and its digest.
- After a continuation, an owner device that still holds the source files of lost versions offers to upload them again as new versions.

## Fork

The owner resolves a fork with a continuation on the branch it keeps, naming the abandoned branch head. Readers then follow the continued branch and report the abandoned one.

## Rules

- Only an owner device signs a continuation, and only after the owner confirms a text that names the revisions that will be abandoned.
- A continuation never deletes the records of the abandoned branch; the reader still lists them as abandoned.
- When the operator retires a service or moves it after data loss, it publishes the final head it can provide, and clients that saw beyond it show the lost-tail warning.
