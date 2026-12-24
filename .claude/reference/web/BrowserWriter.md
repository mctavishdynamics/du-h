# Browser Writer

## Description

The page that creates a vault in a browser with no service, through [BrowserCore](./BrowserCore.md#browser-core), writes files into it, and gives the owner the ciphertext of a storage root to keep.

## Steps

- The owner names the device and the page creates a vault in its memory. The vault lives while the page does, as [VaultCreation](../keys/VaultCreation.md#vault-creation) describes of a client that has nowhere to keep it.
- The owner exports the recovery kit of [RecoveryKit](../keys/RecoveryKit.md#recovery-kit), with or without a passphrase, and the page downloads it as one file. The page warns that a forgotten passphrase makes the kit useless.
- The owner opens the kit from where it was saved, and the page tests it and reads the probe back with the kit alone, as [VaultCreation](../keys/VaultCreation.md#vault-creation) requires. Until then the page marks the vault as not recovery ready.
- The owner adds files or a folder. The page reads them with the paths that the folder gives, in the order of their parents, and the vault takes them as one new revision. A name that the vault rules refuse stops the upload, and the page says why.
- The page shows the tree that the vault holds, each path with the number of its versions, without the items in the trash.
- The owner saves the store. The page writes the objects of the vault as one zip archive, each object under its own key and without compression, so that unpacked it is a storage root that any reader restores with the kit alone.

## Rules

- Nothing leaves the page. The writer talks to no service and holds the only copy of the vault until the owner saves the store, so the page warns when the owner leaves it with unsaved changes.
- The page loads [BrowserLoader](./BrowserLoader.md#browser-loader) into the document itself, gives it no exchange with any service, and keeps the whole vault in the memory of the page.
- The page says at its head that the protocol has not had its external review and that another copy of irreplaceable files must be kept.
- A page requested with the selftest parameter runs the whole way without the owner, from creating a vault to reading a file back with the kit alone, shows the result on the page and reports it to its own address, so that a headless browser can check it.

## Appearance

A plain working page: a warning line, one short introduction and four numbered steps in the order that the owner follows them, each with a status line that keeps its last answer. It uses the font and colour scheme of the platform, with one colour for each tone of a status line. It carries no icons and no motion.
