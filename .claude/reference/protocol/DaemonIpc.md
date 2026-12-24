# Daemon Ipc

## Description

The local interface through which the desktop GUI and the CLI control the per-user daemon. The daemon owns keys, the journal and the decrypted catalog cache; the GUI and the CLI are its clients.

## Channel

- A Unix domain socket in the user's runtime directory, in a folder readable by the user only.
- The daemon accepts a connection only from a process of the same user, checked by peer credentials, and only with the token from a file readable by the user only.

## Operations

- Status, lock, unlock and the evidence of a vault.
- Browse decrypted folders, search the local index and read previews.
- Queue uploads and downloads, pause, resume, cancel, set priority and bandwidth limits, pause all.
- Read the state of the jobs and of the vault. A window asks for it at short intervals; the daemon sends no events.
- Device, recovery and settings actions that an owner device performs.

## Rules

- Every message carries a protocol version; a GUI and a daemon of different versions agree on one or show that an update is needed.
- The daemon answers every request from its journal state; a closed GUI loses nothing.
- Plaintext crosses the socket only to processes of the same user. A preview crosses it in memory and is never written to disk for a window.
- The status names a history that was rolled back or that forks as a security warning, apart from an unreachable service.
