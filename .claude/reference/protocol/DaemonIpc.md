# Daemon Ipc

## Description

The local interface through which the desktop GUI and the CLI control the per-user daemon. The daemon owns keys, the journal and the decrypted catalog cache; the GUI and the CLI are its clients.

## Channel

- A Unix domain socket in the user's runtime directory, in a folder readable by the user only.
- The daemon accepts a connection only from a process of the same user, checked by peer credentials, and only with the token from a file readable by the user only.

## Operations

- Status, lock, unlock and the evidence of a vault.
- Which build the service of the account runs, and how many vaults the account has there.
- Browse decrypted folders, search the local index and read previews.
- Queue uploads of files and whole folders, with the choice for names that are taken. A window can have only the taken names back, each with the size and time of both sides, while the others go; it can ask how much is found so far, and stop before anything is queued.
- Downloads, pause, resume, cancel, set priority and bandwidth limits, pause all, and take ended jobs off the list.
- Look at a link or into a ZIP file of the vault, and start, list, try again and end a [RemoteDownload](../transfer/RemoteDownload.md#remote-download).
- Start an upload again whose source changed, as a new job.
- Give a job that waits for the person another folder or name. It goes on with the parts that are transferred already. For a taken name the client may ask for a new version, or to keep both, and the daemon then finds the free name.
- Download one version, open a private copy of a file with its program, and check every byte of a file without keeping it. The outcome of the last check of each version is kept with its time.
- Check the current version of every file of the vault that has no kept check outcome, in one [VerificationRun](../evidence/VerificationRun.md#verification-run). A client asks which file it reads and how many files it has checked of all, stops it, and reads what it found. Each outcome is kept as for one check.
- An upload from a window names its folder by identifier, so that it goes to the folder that was on screen, wherever the person is by then. The command line names a path.
- Start, check, pause, resume and cancel a [RecoveredImport](../recovery/RecoveredImport.md#recovered-import), also while this computer has no vault, and its state.
- Look, start, pause, resume and cancel a [RecoveredRestore](../recovery/RecoveredRestore.md#recovered-restore), also while this computer has no vault or is locked, and its state.
- Begin and end the [VaultMount](../desktop/VaultMount.md#vault-mount). The status names its folder, whether it is there, why not, and how many staging files wait.
- Begin, list, pause, resume, end and rejoin a [FolderSync](../desktop/FolderSync.md#folder-sync), and answer its question about deletions. An answer names the question that the person saw, and one that changed meanwhile is refused.
- Read the state of the jobs and of the vault, once or as events. A client may also ask for it at short intervals.
- Device actions: list the devices, pair, approve and reject a request, remove a device, send the keys again, and ask to own the vault.
- Recovery actions: export and test a kit, renew its storage locations, replace the recovery key, check the read paths to the storage, and run a recovery drill.
- Settings actions: the unlock passphrase, the keyring, the lock with the screen, bandwidth and worker limits, the limit for earlier versions, and the deployment profile.

## Events

- A client that sends `subscribe` gets one line for each event, on that connection and until one side ends it. The daemon checks the user, the protocol version and the token as for every request, and sends nothing before that.
- The first events hold the whole state and the list of jobs. Later ones hold the state when it changed, and of the jobs those that changed and the numbers of those that left the list. A client that connects again has therefore missed nothing.
- The state names the [VaultMount](../desktop/VaultMount.md#vault-mount), each [FolderSync](../desktop/FolderSync.md#folder-sync) with its question about deletions, and the [VerificationRun](../evidence/VerificationRun.md#verification-run) of the vault with the file it reads, how many files it has checked of all, and the files that did not verify in its last run. A change of any is told at once.
- An event holds what the same client could ask for at that moment and nothing else. After a lock the names are gone from the jobs and from the run.
- Changes that come close together are one event. What has no moment of its own, such as a speed, is looked at once a second. A line comes at least every 15 seconds, so that a client can tell a daemon that hangs.
- At most 16 clients listen at once. One that takes nothing for 10 seconds is let go. Neither holds up the work of the daemon or the answers to others.
- An event only makes a client faster. A client that never listens works, and a window that listens keeps its intervals.

## Rules

- An upload that needs more than the vault has free is refused as a whole, before anything is sent.
- Every message carries a protocol version; a GUI and a daemon of different versions agree on one or show that an update is needed.
- The daemon answers every request from its journal state; a closed GUI loses nothing.
- The list of jobs holds every job that has not ended and the last ones that ended; older ones are asked for in pages. A client that names the state that it has seen gets a short answer when nothing changed.
- Only one daemon runs for a state folder. A second one ends before it touches anything.
- A client waits ten seconds for the state and a minute for a reading. What changes something or reads whole files has no limit. A daemon that does not answer in time is said to hang. A client can end it and start another, which goes on from the journal.
- A daemon with a broken state ends itself, so that the next one goes on from the journal. It never stays without answers.
- The private copies of opened files are readable by the user only. They are removed on lock and at the start.
- Plaintext crosses the socket only to processes of the same user. A preview crosses it in memory and is never written to disk for a window.
- A refusal that a client answers with a question, such as that of a protected recovery kit, carries a code beside its text.
- The status names a history that was rolled back or that forks as a security warning, apart from an unreachable service.
