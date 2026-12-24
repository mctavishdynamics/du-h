# Restore Writing

## Description

How the reader writes restored files into an output directory safely, resumably and without escaping the output.

## Rules

- Every written path stays below the output root. Names with a slash, a dot-dot component or an absolute form are refused, and the reader never follows a symbolic link that exists in the output.
- Names follow [RestoreNames](../names/RestoreNames.md#restore-names).
- Each file is written as a private partial file in its destination folder, verified against its whole-file digest, synced, and renamed to its final name without replacing an existing entry.
- Restored files, the folders that the reader makes, its journal and the name map are private to the user who runs it.
- An existing user file is never overwritten. The collision policy is skip by default; keep both writes a mapped name; overwrite needs an explicit option.
- Retained versions restore next to the current one under a name with the revision number, through the name map, unless only the current versions were selected.
- A restore journal in a hidden folder of the output records finished entries and durable ranges, so that a restore resumes after power loss.
- Trashed nodes are restored only when selected or with the include trash option, into a folder for restored trash at the output root, recorded in the name map with their original location. What was in the trash before its folder followed comes back at its place inside that folder.
- A finished entry counts as done only while its file still has the size and digest of its version. A file that was changed since the restore stays as it is, unless the owner chose overwrite.
- The free space is compared with the bytes to write before the first file. When it is too small, the reader stops with both numbers, unless the owner chose to ignore them. A full or read-only disk ends the restore at once with the next step, because each later file would fail as well.
- Progress goes to standard error and says that stopping is safe.
- Restored files get their recorded modification time.
