# Migration

## Description

How an owner moves in from another drive, such as a hosted one, a network share or an encrypted archive of another program, and knows that everything arrived before the old copy goes.

## Source

- A folder on a computer of the owner. It can be the folder that the other drive keeps in sync, or a mount of it, also a read-only one. The drive talks to no other provider itself.
- What is encrypted in the old place is opened there by its own program, on a computer that the owner trusts. No password of it goes to the service or its operator, and the content goes through the normal [UploadContract](../transfer/UploadContract.md#upload-contract), which encrypts it before anything leaves.
- On a mount whose files have no lasting identity, the size and the modified time stand for it in the checks of [SourceConsistency](../transfer/SourceConsistency.md#source-consistency). What was sent is compared with a second read in every case.

## Steps

- A dry run says what an import would do and changes nothing: the files that are new, those that differ, those that the vault has already, the space that they take, and what cannot come along and why.
- The import puts what is in the folder into a folder of the vault, which it makes when it is missing. It sends only what is new or changed, so that the same command brings the last changes later.
- The comparison names every file and folder that only one side has, each that is a file on one side and a folder on the other, and each file of another size. In full it also reads every local file and compares its digest with the signed one of the vault. It says how many files and bytes are the same, and ends with a status of its own when anything differs.
- What was left out of the import, such as a link, counts as a difference.
- The owner keeps the old data until the comparison finds no difference, the vault is in its copies, and a restore with the reader was tried.

## Rules

- An import never changes or deletes anything in the source, and deletes nothing in the vault.
- It keeps to the limits of the transfers, journals completed work, and goes on after an interruption without sending a file twice.
- Share links, versions and access lists of the old place do not come along, and the client says so.
