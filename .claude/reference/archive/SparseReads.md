# Sparse Reads

## Description

Reading a small range of a large version, such as a video seek, without fetching whole segments and without exposing unverified bytes.

## Rules

- The transfer segment size and the read granularity are separate. A seek reads only the ciphertext ranges that cover the requested windows.
- Each returned window is verified against the authenticated version context before any byte of it reaches a decoder, a player or a file.
- Range requests are coalesced, and their allocation is bounded before decoding.
- Seek, truncation, substitution and reordering fixtures run against the native, browser and independent readers.

## Candidate

```
level: open qualification
windowBytes: 1048576
hashBytes: 32
approach: A paged index of window hashes inside the encrypted manifest, and the seekable reader of the age library over a coalescing range source on native clients. Browser behaviour is tested separately.
cost: At 32 bytes per 1 MiB window the index costs 32 MiB per TiB of original.
```
