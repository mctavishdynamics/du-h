# Reader Findings

## Description

The findings that a reader records while it opens a vault from raw sources, so that the same objects give the same findings in every reader and each finding names its reason.

## Opening

- A reader opens a vault from the given sources and the recovery kit, with the history selector of [ReaderCommands.options](./ReaderCommands.md#options), a revision when it is asked for one, and a saved head checkpoint when one is given.
- When the vault cannot be loaded, the reader reports the finding of the failure and an unsupported format finding for each problem that needs a newer reader. Nothing is then left to read.
- Of the problems that the load reports, one that needs a newer reader is an unsupported format finding, and an access problem is an insufficient access finding. A record that is damaged in every source that has it is damaged ciphertext. Another damaged copy is no finding, because a valid copy replaces it.
- The kit opens only its own recovery epoch. The recovery recipient of the kit is the one that the history pins for the epoch of the kit at the verified head, or the recipient that the bootstrap pins for the bootstrap epoch. Otherwise the finding is a wrong key and nothing is left to read. The reader checks this before it judges a fork. At an unresolved fork it checks against the last revision that the branches share.

## Findings

- A fork that no continuation resolved is conflicting histories, with its branches and the selector that names one of them.
- No verified revision after the bootstrap is a missing revision, and so is a revision that the records name above every verified head.
- A revision record that does not verify is damaged ciphertext, or an unsupported format when it needs a newer reader. It is a finding only when no valid revision replaces it at its number, and its reason names its revision, its digest and the cause.
- A selected revision above the verified head is a missing revision when a record or a checkpoint names one that high, and the usage outcome otherwise. The reader never shows another revision instead.
- A replay that stops gives a wrong key for a key that the reader lacks, an unsupported format for a newer format, a missing revision for an invalid body, and damaged ciphertext otherwise.
- A saved checkpoint that does not verify, or whose signer is not an owner device as [HeadCheckpoint](../archive/HeadCheckpoint.md#head-checkpoint) requires, is damaged ciphertext, one that names another vault or another revision at its number is conflicting histories, and one that is newer than the verified head is a missing revision.
- A checkpoint that a source holds is judged by the same rules. One that does not verify is no finding, because anybody can put it there. One that is newer than the verified head shows that revisions are lost.
- A snapshot gives its own report and changes no finding.
- The reader records each finding once. When several findings apply, the outcome of the reader is the first of them in the order of [ReaderOutcomes](./ReaderOutcomes.md#reader-outcomes).
