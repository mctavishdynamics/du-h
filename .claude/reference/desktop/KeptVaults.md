# Kept Vaults

## Description

How a computer moves to another server or vault and back. The vault that was open is set aside whole, and nothing of it is deleted.

## Steps

- The owner asks for another server. The client says which transfers stop and what is kept.
- The daemon locks the vault, stops its transfers and sets aside its sealed keystore, its settings, its [TransferJournal](../transfer/TransferJournal.md#transfer-journal) and its account session, in a folder that only the user can read.
- The daemon starts again without a vault, and the client offers to create or join one, and to go back to each vault set aside.
- Going back sets the present vault aside in the same way and brings the other one back. It is locked, as [LockAndUnlock](../keys/LockAndUnlock.md#lock-and-unlock) describes, and its transfers go on after the unlock from where [TransferStates](../transfer/TransferStates.md#transfer-states) left them.

## Rules

- A computer has one main vault open at a time. In the team-sharing phase, the shared vaults that joined it are open beside it, and are set aside and brought back with it.
- The move is recorded before the first file moves, so that a crash in the middle continues it at the next start and never mixes two vaults.
- A vault set aside is listed by its server, the start of its identifier and the time. Its name is encrypted and needs the unlock.
- A device set aside keeps its grant. An owner removes it on another device if it should lose access.
- Nothing here deletes a vault set aside.
