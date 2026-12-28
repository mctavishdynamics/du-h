# Verification Run

## Description

The run that reads back every current file version of a vault that has no kept check outcome, in place of one file at a time.

## Files

- A file is unverified while its current version has no kept check outcome on this device. The run checks each unverified file of the vault that is not in its trash.
- It reads no version that has a kept check outcome again, no earlier version of a file, and no file in the trash.
- It takes the files and their current versions from the catalog when it starts, so that the count of all is known. A file or a version that arrives while it runs waits for another run.
- It reads nothing while the vault is locked. A lock ends the run, and the outcomes that were kept before stay.

## Check

- Each file is checked as the verified flag of [EvidenceStatus](./EvidenceStatus.md#evidence-status) describes. The whole current version is read back from a named replica, authenticated and compared with the whole-file digest.
- A file that does not verify does not end the run. It keeps the failed outcome with the reason, and the run goes on with the next file.
- A check that a stop, a lock or a lost connection cuts short keeps no outcome. That file stays unverified.

## Progress

- A client asks at any time which file the run reads and how many files it has checked of all, and it can stop the run.
- The run outlives the client that started it. The daemon goes on when its window or a command closes, and a client that connects later sees the run and can stop it. A browser runs it in its page, so a lock, a reload or a closed tab ends it.

## Outcome

- The outcome of each check is kept with its version and its time, as for a check of one file. The verified flag of [EvidenceStatus](./EvidenceStatus.md#evidence-status) shows it, with the time and replica, or that it failed.
- At the end the run says how many files it checked and names each file that did not verify with its reason. A client asks for this until another run starts or the vault locks. After a lock the names are gone and the failed outcome of each version stays.
- A stopped run keeps the outcomes of the files that it checked and says how many files are left.
- When no file is unverified, the run ends at once and says so.
