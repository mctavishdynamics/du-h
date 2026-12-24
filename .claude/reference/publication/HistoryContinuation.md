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
- Two valid stored revisions with the same number are a fork. A continuation that storage already holds decides it by the rules below. Without one the service does not choose: it serves both branches and takes no change of this vault except the continuation of an owner device. Every other vault works as usual.
- A second valid revision at or below the head of the database is a fork too, also when it does not follow that head. The state of the vault says after which revision the history forks and names the last revision of each branch. Copies of a revision, revisions of an unknown signer or without a predecessor, and branches that a continuation gave up are no fork.
- The owner device can keep either branch. When it keeps one that leaves the history before the head, the service takes the head back, and the signer must be an owner device at that head too.
- When a part of the stored history is missing or damaged, only this vault takes no change until it is repaired.
- A vault that only storage knows has no account in the database. The service names it to the operator and does not guess an account. The operator adopts it for an account, by the same checks.
- When storage holds every revision that clients saw, nothing more happens and no client sees a difference.

## Lost Tail

- When no root holds revisions that a client verified, that client shows the security warning of a smaller head and lists the versions it knows were committed after the available head.
- The owner can wait for the operator, or declare a continuation on an owner device: a [CatalogRevision](../archive/CatalogRevision.md#catalog-revision) on the available head whose continuation field names the lost head and its digest.
- When only another device saw the lost end, that device shows its number and digest, and the owner gives them to the owner device.
- A device takes a continuation as the reason for a smaller head only when it sees it for the first time and it names a head at least as high as the one that the device verified. The same continuation never excuses a later rollback.
- After a continuation, an owner device that still holds the source files of lost versions offers to upload them again as new versions.

## Fork

The owner resolves a fork with a continuation on the branch it keeps, naming the abandoned branch head. The choice shows for each end when and by which device it was written and the names in it. Readers then follow the continued branch and report the abandoned one.

## Repair

- A device that may only contribute can sign a revision that no reader can apply, and the service cannot see that. Every client then shows the vault before that revision, takes no change, and says as a security warning which device signed which revision. The files stay readable, and the way to the repair and back is open.
- An owner device offers a repair: a continuation on the last good revision that abandons everything after it. The device that signed the revision is removed in the same revision, with new keys, unless it is the owner device itself.
- The service accepts a continuation of an owner device on an earlier revision when it abandons the head that the service has. It keeps the abandoned revisions and their objects.

## Removed Owner

- A removed owner device can still sign on the revisions from before its removal. Its continuation abandons nothing where the abandoned branch removed it, and also none of a device that it added on its own branch. What remains is a fork, which every reader reports.
- Each client remembers the owner grants that it verified and whether they were revoked. It refuses a continuation of a removed device as a security warning also when the store does not show the removal.
- When two owner devices removed each other, neither continuation counts. A third owner device decides, or the owner names a branch in the reader.

## Undone Removals

- A choice that gives up the removal of a device names that device before the owner confirms.
- The continuation itself removes it again and starts a new access epoch, so that there is no moment in which the device has access.
- Two branches can use the same epoch number for different keys. A device decides by the signed revisions of the kept branch which of its keys are the present ones, and keeps the others.

## Rules

- Only an owner device signs a continuation, and only after the owner confirms a text that names the revisions that will be abandoned, by typing it.
- Until then no device shows the vault as open. The owner sees both ends with their revisions, devices, times and names.
- A damaged revision record, or a revision whose predecessors are missing, is the security warning at once and stops writing. A record of a newer format asks for an update of the app instead. A complete revision of a signer without a grant is skipped.
- A continuation never deletes the records of the abandoned branch; the reader still lists them as abandoned.
- When the operator retires a service or moves it after data loss, it publishes the final head it can provide, and clients that saw beyond it show the lost-tail warning.
