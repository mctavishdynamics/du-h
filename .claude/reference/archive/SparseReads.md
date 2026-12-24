# Sparse Reads

## Description

Reading a small range of a large version, such as a video seek, without decrypting whole segments and without exposing unverified bytes.

## Rules

- The transfer segment size and the read granularity are separate. A seek fetches the segment objects that cover the requested windows and decrypts only the ranges that cover them. It reads no other segment.
- Each returned window is verified against the authenticated version context before any byte of it reaches a decoder, a player or a file.
- The allocation of a read is bounded before decoding.
- Truncation, substitution and reordering fixtures run against the native, browser and independent readers. The independent reader reads whole files and need not seek.

## Candidate

```
level: open qualification
windowBytes: 1048576
hashBytes: 32
approach: A paged index of window hashes inside the encrypted manifest, and the seekable reader of the age library over a coalescing range source on native clients. Reads of ciphertext ranges inside a segment, and the seek fixtures of the native and browser readers, stay open until this candidate is qualified.
cost: At 32 bytes per 1 MiB window the index costs 32 MiB per TiB of original.
```
