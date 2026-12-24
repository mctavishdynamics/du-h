# Daemon Ipc

## Description

The local interface through which the desktop GUI and the CLI control the per-user daemon. The daemon owns keys, the journal and the decrypted catalog cache; the GUI and the CLI are its clients.

## Channel

- A Unix domain socket in the user's runtime directory, in a folder readable by the user only.
- The daemon accepts a connection only from a process of the same user, checked by peer credentials, and only with the token from a file readable by the user only.

## Operations

- Status, lock, unlock and the evidence of a vault.
- Browse decrypted folders, search the local index and read previews.
- Queue uploads of files and whole folders, with the choice for names that are taken, and downloads, pause, resume, cancel, set priority and bandwidth limits, pause all, and take ended jobs off the list.
- Start an upload again whose source changed, as a new job.
- Give a job that waits for the person another folder or name. It goes on with the parts that are transferred already.
- Download one version, open a private copy of a file with its program, and check every byte of a file without keeping it. The outcome of the last check of each version is kept with its time.
- An upload from a window names its folder by identifier, so that it goes to the folder that was on screen, wherever the person is by then. The command line names a path.
- Subscribe to job and state events.
- Device, recovery and settings actions that an owner device performs.

## Rules

- Every message carries a protocol version; a GUI and a daemon of different versions agree on one or show that an update is needed.
- The daemon answers every request from its journal state; a closed GUI loses nothing.
- The list of jobs holds every job that has not ended and the last ones that ended; older ones are asked for in pages. A client that names the state that it has seen gets a short answer when nothing changed.
- Only one daemon runs for a state folder. A second one ends before it touches anything.
- A daemon with a broken state ends itself, so that the next one goes on from the journal. It never stays without answers.
- The private copies of opened files are readable by the user only. They are removed on lock and at the start.
- Plaintext crosses the socket only to processes of the same user. A preview crosses it in memory and is never written to disk for a window.
- A refusal that a client answers with a question, such as that of a protected recovery kit, carries a code beside its text.
- The status names a history that was rolled back or that forks as a security warning, apart from an unreachable service.
