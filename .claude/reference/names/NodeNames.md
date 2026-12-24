# Node Names

## Description

What a file or folder name is in the vault, which bytes identify it, and the collision key that detects names that look or fold alike.

## Identity

A name is stored as the exact UTF-8 bytes that the user or the source gave, with its case and normalization form. Those bytes are its identity; restore to a file system that keeps bytes writes them unchanged.

## Collision Key

The name converted to Unicode Normalization Form C, then folded with Unicode simple case folding without any locale. It serves only to detect collisions and to match a search query, and never replaces the stored name.

## Name Key Version

The archive format records the Unicode version of the collision key. The first format version pins the version of the selected library when the format freezes; a later format can change it only with a new nameKeyVersion, and readers keep each shipped one.

## Limits

```
maximumNameBytes: 255
```

## Rules

- A name is valid UTF-8, is not empty, contains no slash and no NUL, and is not . or .. alone. It is at most the maximum name bytes.
- A source name that is not valid UTF-8 or breaks another rule is reported in the preflight of an upload; the user renames or skips that entry. Nothing is renamed silently.
- Two siblings never have the same bytes.
- Siblings whose collision keys are equal exist only when one upload brings both from a source folder that holds both, such as file.txt and FILE.txt from a Linux folder. Clients show such siblings with a similar names marker.
- Any other new name whose collision key equals that of a sibling is a name collision. For an upload or a restore from trash the person decides, as [CollisionDialog](../interface/CollisionDialog.md#collision-dialog) states. A rename, a move or a new folder is refused with a message that names both names.
- Clients validate names; the service cannot. An authorized writer can still write an invalid name, so a reader that restores refuses a node whose name breaks a rule, with its subtree, and reports the restore as incomplete.
- Symbolic links are not stored in v1. Upload preflight lists each link as skipped and never follows one.
- An entry that is neither a regular file nor a folder, such as a named pipe, a socket or a device, is listed as skipped by the upload preflight and never read.

## Fixtures

- file.txt and FILE.txt in one folder.
- The NFC and the NFD spelling of one name, such as café, in one folder.
- The fullwidth Test：1.jpg next to Test:1.jpg.
- aux.c, NUL.tar.gz, COM¹, a name that ends with a period, and a:b.
- A name with the Turkish dotless and dotted i, to prove that the fold uses no locale.

## Level

The collision key and the sibling rule are author defaults that the format review confirms before the format freezes.
