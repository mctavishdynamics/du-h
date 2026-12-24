# Recovery Kit

## Description

The recovery key file, one portable versioned bundle that, with read access to the raw archive and the open-source reader, restores every retained version of a vault. It is the only secret the disaster drill allows.

## Contents

```
header: Readable text that says what the file is, so that a person recognises it years later. It names the product, says that this is the recovery key of one vault, gives the vault identifier, the creation date, the kit format version, the recovery epoch, the archive formats that the kit was made for and whether a passphrase protects the key block, names the open-source reader that restores the vault, and says that whoever holds it and the archive can read every file, and that without it and without an enrolled device the files cannot be recovered by anyone, operator and support included. It lists the location hints, also when a passphrase protects the key block, because they open nothing without credentials, and it shows a restore command for the first of them.
recoveryIdentity: The private identity of the recovery recipient of [KeyRoles](./KeyRoles.md#key-roles).
trustAnchor: The public owner signing key of the vault at creation, which authenticates every later signer.
vaultId: The vault identifier.
recoveryEpoch: The recovery epoch that this kit opens.
formats: Identifiers of the kit format and the archive formats it was made for.
locationHints: Where the archive is: for each storage target the bucket and prefix with endpoint and region, or a folder. Never the address of the service, which may be gone, and never credentials. Hints can become stale; the reader also accepts explicit roots.
bootstrap: The bootstrap record of the vault, which holds no secret, so that the loss of that one small object does not cost the vault. Kits made before it was added stay valid, and older readers ignore it.
checksum: A checksum inside the key block, computed over its protection marker and its payload, so that a damaged or mistyped kit fails with a clear message that a person can act on.
```

## Form

The kit is one UTF-8 text file with the readable header followed by an armoured key block, so that it can also be kept as a printout or in a password manager. The header is never encrypted. The armour marks the start and the end of the block with a line each, with standard base64 between them in which whitespace is ignored, so that a printed copy that is wrapped or spaced still reads. The kit body uses the field encoding of the archive format. The exact armour lines, protection markers, checksum length and field tags are part of the published format and freeze with it.

## Passphrase Option

Off by default. The owner can protect the key block with a passphrase through the passphrase encryption of the selected library. Setup then explains that a forgotten passphrase makes the kit useless, and that the passphrase must be kept apart from the kit.

## Reading

- A reader takes every field of a kit from the key block. The header is for a person and is never read.
- The key block states whether it is protected, so a reader knows whether it needs a passphrase before it opens the kit. An unprotected kit opens without a passphrase. A protected kit opens only with its passphrase, and a wrong passphrase is a wrong key and not a damaged kit.
- A kit with no key block, a block without its end line, an armour that is not valid base64, a block too short for its protection marker and checksum, or a checksum that does not match is refused as a damaged or mistyped kit.
- An unknown protection or an unknown kit format version is an unsupported format, and the message of an unknown kit format version names the version it needs. A reader reads every kit format version that ever shipped, and a writer writes the present one.
- A field of the kit body that the reader does not know is ignored unless it is critical, in which case the kit is an unsupported format, as for a record of the archive.

## Rules

- The kit is generated on the client, exported by a deliberate action of the owner and never sent to the service, synchronised, logged or placed in a transfer journal. In the team-sharing phase, the kit of a shared vault is the one exception: the main vault of the owner holds it as an encrypted file, and the offline kit is the one of the main vault.
- The device that created the vault keeps the kit only until it is tested, sealed with the keys of the device. The successful test deletes it.
- A kit made at vault creation keeps working after device enrolment, renames, uploads, moves, new storage targets, scope key rotation and successor signing keys. Only a recovery key rotation makes a new kit necessary, and only for history written after it.
- When the storage moved, the owner can make a new file from a saved kit: the same key with the present locations. Devices do not keep the key after the test, so it needs the saved kit. The old file keeps working, a protected kit stays protected, and nothing overwrites a file.
- The kit alone is sufficient besides archive access. No database dump, verification file, password, token or copy of a device is needed.
- Setup recommends two copies in separate places, such as an offline medium and a password manager, and warns when the chosen location is on the same file system as the client's own data.
- The kit can be tested entirely offline with the reader at any time.

## Readiness

- Recovery is ready only after the owner reopened an exported copy from where it was saved, the client decrypted a fresh challenge with it and matched its trust anchor and vault, and the reader round trip of vault creation succeeded with that kit against a recovery root without the service. A round trip through the service proves the kit only, and the client words it so.
- Until then the client shows one interrupting prompt that explains the risk, then a quiet persistent marker on the vault and in settings that leads to the export. It does not repeat modal dialogs.
- The client prompts again when the risk changes, such as when the last owner device is about to sign out or be removed, or when a recovery key rotation has not finished.
- Each client also offers a new kit, through a recovery key rotation, whenever the owner is unsure where the kit is.

## Wording

- Setup states plainly that no operator or support person can restore data without the kit or an enrolled device.
- A device without a kept kit whose recovery is not ready says so, and never offers a step that cannot work.
- No text says that a forgotten unlock passphrase is harmless while the vault may have no other device.
- No text suggests that the owner will never need the kit.
