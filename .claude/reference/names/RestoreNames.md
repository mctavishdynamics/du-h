# Restore Names

## Description

How a restore or a download writes vault names onto a destination file system without losing a file, overwriting one variant with another, or changing anything on a second run.

## Probing

- Before writing, the writer probes each destination volume in a temporary directory that it then removes: whether names that differ only in case are distinct, whether NFC and NFD spellings are distinct, whether the Windows forbidden characters, reserved device names and trailing periods or spaces are accepted, and whether a file at a full path longer than 260 characters can be created.
- It records the probe result in its journal and its report. It never decides from the name of the operating system.
- When a probe cannot run, the writer assumes the strictest rules: case-insensitive, normalization-insensitive, Windows rules and no path longer than 260 characters.
- The owner can force Windows rules for a destination that will move to Windows later.

## Windows Rules

- The characters less-than, greater-than, colon, double quote, slash, backslash, vertical bar, question mark, asterisk, NUL and the control characters 1 to 31 are forbidden.
- CON, PRN, AUX, NUL, COM1 to COM9, LPT1 to LPT9 and the forms with the superscript digits ¹ ² ³ are reserved, compared case-insensitively on the part of the name before the first period, so NUL.tar.gz is reserved.
- A name may not end with a period or a space.
- A full path is the absolute path of the entry at the destination, with its written name. When the probe did not show that a path longer than 260 characters works, or Windows rules are forced, the writer reports every full path of the restore set that is longer, before it writes the first file.
- The report of a long path does not stop the restore. An entry that then cannot be written is reported as not restored.

## Collisions

- The writer computes the [NodeNames](./NodeNames.md#node-names) collision key, or the exact key the probe showed, for every name of the whole restore set and the existing entries of each destination folder, before it writes any file.
- Names that collide, and names that break the destination rules, get a written name. Each forbidden character, and a trailing period or space, becomes an underscore, and a reserved base name gets an underscore appended. If the result still collides, a suffix of a space, a tilde and the smallest free number goes before the extension.
- The assignment is deterministic: entries are processed in the order of their stored name bytes, so two runs give the same written names.

## Name Map

- Every entry written under another name appears in the name map file `restore-name-map.json` at the root of the output, with the original name bytes in base64, the original name as text, the written path and the reason.
- A restore into an output keeps the entries that earlier restores into the same output recorded. An entry ends when a file is written at its path under its own name, and an entry of a file that this restore did not write replaces none.
- A file of that name that is no name map is never replaced. The mapped names are then not recorded, which is a problem of the destination.
- The name map is the only source for reversing a mapping. A written name is never decoded by guessing from its characters, so a real fullwidth colon stays a real fullwidth colon.
- An import of restored files back into a vault reads the name map and restores the original names.

## Rules

- A restore never overwrites an existing destination file unless the owner chose a collision policy that allows it.
- A second run over a completed restore with the same options changes nothing and reports zero changes.
- The report lists every mapped name and every skipped entry.
