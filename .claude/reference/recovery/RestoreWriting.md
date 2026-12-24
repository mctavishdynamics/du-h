# Restore Writing

## Description

How the reader writes restored files into an output directory safely, resumably and without escaping the output.

## Rules

- Every written path stays below the output root. Names with a slash, a dot-dot component or an absolute form are refused, and the reader never follows a symbolic link that exists in the output. A node whose stored name breaks the vault name rules of [NodeNames](../names/NodeNames.md#node-names) is refused with everything below it, and the restore ends with the incomplete restore outcome.
- The output folder is created when it does not exist. An output that exists and is not a folder is the destination problem outcome.
- A restore of one path writes the selected file or folder at the output root under its own name, with everything below the folder inside it. A restore of the whole vault writes the children of the root at the output root.
- A restore writes nothing when the history has an unresolved fork.
- Names follow [RestoreNames](../names/RestoreNames.md#restore-names).
- Each file is written as a private partial file in its destination folder, verified against its whole-file digest, synced, and renamed to its final name without replacing an existing entry.
- Restored files, the folders that the reader makes, its journal and the name map are private to the user who runs it.
- An existing user file is never overwritten. The collision policy is skip by default; keep both writes a mapped name; overwrite needs an explicit option, and it never replaces a folder or a symbolic link.
- A restored folder whose name equals a folder that the output already holds is merged into it. The restored entries go into the existing folder, the folder itself is not mapped, and it gets the recorded modification time of the vault folder.
- Retained versions restore next to the current one under a name with the revision number, through the name map, unless only the current versions were selected.
- A version that was selected by its revision number is written under the same name as in a restore of all versions. When that revision committed several versions of the file, the last one is written.
- A restore journal in a hidden folder of the output records finished entries and durable ranges, so that a restore resumes after power loss. Before it continues a partial file, the reader checks each durable range against the segment digests of the manifest and writes again from the first range that does not match.
- Trashed nodes are restored only with the include trash option, into a folder named `Restored trash` at the output root, recorded in the name map with their original location. What was in the trash before its folder followed comes back at its place inside that folder.
- Beside a selected path, the include trash option restores the trashed nodes whose original folder is the selected folder or lies below it. Without a path it restores all of them. A trashed folder brings everything below it.
- A selected path that names something in trash is written into `Restored trash`, and needs the include trash option.
- A finished entry counts as done only while its file still has the size and digest of its version. A file that was changed since the restore stays as it is, unless the owner chose overwrite.
- The free space is compared with the bytes to write before the first file. When it is too small, the reader stops with both numbers, unless the owner chose to ignore them. A full or read-only disk ends the restore at once with the next step, because each later file would fail as well.
- Progress goes to standard error and says that stopping is safe.
- Restored files and folders get their recorded modification time.
