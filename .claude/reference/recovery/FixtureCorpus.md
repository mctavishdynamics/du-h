# Fixture Corpus

## Description

The committed corpus of archives and cases that the readers of [ArchiveFormat](../archive/ArchiveFormat.md#archive-format) are qualified against, what one case states, and how each reader runs the same cases.

## Archives

- An archive is a directory that holds a storage root in the layout of [ArchiveFormat](../archive/ArchiveFormat.md#archive-format), the recovery kit of its vault, the head numbers that its writer ended at and a checkpoint of that head.
- The history archive is written by the native writer with segments and windows smaller than the production values, so that one file has many of each. It holds a folder with an empty folder inside it, an empty file, a small file, a file of several segments, a file that is renamed, moved to another folder, given two further versions and put in the trash, and a file whose earlier version is current again.
- The browser archive is written through the browser client core. It holds a folder of files, a file of several segments, a name with non-ASCII letters, an empty file, a second version, a rename, a new folder, a moved file and a trashed file.
- Where a fixture is damage of another archive, the corpus holds a copy of that archive with a single thing changed. No copy changes the archive that it was made from, so that a reader can be given both as sources.

## Manifest

- One manifest holds the identifier of its own format and the list of cases.
- A case names the command of the reader and its arguments, which are relative to the manifest, and how many times it runs against the same output. A case can prepare symbolic links in the output before its first run.
- A case states the exit code of [ReaderOutcomes](./ReaderOutcomes.md#reader-outcomes) that the reader ends with. It can also state a fact that the report must name, such as the format version that the reader needs, a head whose freshness is unverified, the number of revisions by which a root lags, a branch head that a continuation abandoned, a name that the catalog lists, or whether a snapshot matches the replay.
- A case that checks a restore states the regular files below the output with the BLAKE3 digest of each, where an entry without a digest is checked for presence only. It states the files that the reader must not write, the entries of the name map of [RestoreNames](../names/RestoreNames.md#restore-names), and that nothing is written outside the output.
- A case can state text that the report must not hold, and the JSON document of a catalog export without its freshness text, so that every reader writes the same document.

## Readers

- The native recovery reader runs every case. Its runner starts each case in an empty output folder and an empty folder outside it, and gives the reader the paths of the corpus relative to the manifest.
- The same runner runs every case a second time with each source read over S3, through a local S3 server that holds a copy of the archives, when the path of such a server is given to it. The kit stays a local file and the credentials come from a local profile.
- The second reader, in Go, runs every case of the same manifest with its own runner and its own binary. Its runner refuses a manifest whose format identifier it does not know.
- The browser reader runs every case through the read operation of the browser client core, which has no command line and no output folder. It takes the command of a case as the choice whether versions are read in full, maps the arguments of the case onto that operation, compares the outcome that its findings and its version reads give with the exit code of the case, where a destination outcome expects a clean read, and compares the digests of a restore of current versions whose names are plain.

## Known Answers

- The vectors fix the keys, so that the bytes that an independent implementation recomputes are exact.
- They hold one owner key pair, one encoded bootstrap record of that owner with its digest and its decoded fields, one sample of the field encoding, and the bytes that the signature of a bootstrap covers.
- The second reader checks each vector in its own tests.

## Generation

- The corpus is written once and committed, because keys and ciphertext are random. A list of the digest of every file and the expectation of every case is committed with it, and a test compares both. What the list names never changes.
- A later case is added beside the others. The same command, given the directory that exists, makes only the cases that the manifest lacks and adds them to the list.
- One command writes the whole corpus into a directory that does not exist yet and refuses a directory that exists. It writes the native archives first, which write the manifest anew, and then the browser build writes its own archive and appends its cases to the manifest.
- A new field, record kind or rule of the format comes with its cases.

## Run

- One command runs the readers at the same time and reports the result of each, and ends with a failure when one of them fails.
- It runs the whole Rust test suite, the Go reader with its own runner, and the browser build over the manifest. When a browser is installed, it also checks the page of the browser writer in a headless browser, as that declaration requires.
