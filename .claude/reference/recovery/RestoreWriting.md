# Restore Writing

## Description

How the reader writes restored files into an output directory safely, resumably and without escaping the output.

## Rules

- Every written path stays below the output root. Names with a slash, a dot-dot component or an absolute form are refused, and the reader never follows a symbolic link that exists in the output. A node whose stored name breaks the vault name rules of [NodeNames](../names/NodeNames.md#node-names) is refused with everything below it, and the restore ends with the incomplete restore outcome.
- The output folder is created when it does not exist. An output that exists and is not a folder is the destination problem outcome.
- A restore writes nothing when the history has an unresolved fork.
- Names follow [RestoreNames](../names/RestoreNames.md#restore-names).
- Each file is written as a private partial file in its destination folder, verified against its whole-file digest, synced, and renamed to its final name without replacing an existing entry.
- An existing user file is never overwritten. The collision policy is skip by default; keep both writes a mapped name; overwrite needs an explicit option, and it never replaces a folder or a symbolic link.
- A restored folder whose name equals a folder that the output already holds is merged into it. The restored entries go into the existing folder, the folder itself is not mapped, and it gets the recorded modification time of the vault folder.
- Retained versions restore next to the current one under a name with the revision number, through the name map, unless only the current versions were selected.
- A restore journal in a hidden folder of the output records finished entries and durable ranges, so that a restore resumes after power loss. Before it continues a partial file, the reader checks each durable range against the segment digests of the manifest and writes again from the first range that does not match.
- Trashed nodes are restored only when selected or with the include trash option, into a folder named `Restored trash` at the output root, recorded in the name map with their original location.
- Restored files and folders get their recorded modification time.
