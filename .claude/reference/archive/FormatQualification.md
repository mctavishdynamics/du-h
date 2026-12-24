# Format Qualification

## Description

The open choices of the archive format and their gates. The guarantees of the format are fixed; the container, signature encoding and sizes are chosen only from this evidence.

## Level

open qualification

## Candidates

```
container: Binary age v1, one fresh encryption operation per segment, with the version identity as an age recipient and the scope and recovery recipients wrapping it. The Rust age crate is pre-1.0 and documented as beta.
fallbackContainer: A reviewed framed format on the supported XChaCha20-Poly1305 APIs of libsodium, with an independent reader, if age fails a gate.
signature: Detached Ed25519 signatures over a canonical encoding, verified with strict rules: the public key and the point of the signature are canonical encodings and neither is a point of small order, the scalar is below the group order, and the cofactorless equation holds. A reader refuses every other signature. The choice is subject to protocol review.
encoding: A canonical deterministic binary encoding with explicit critical flags; the choice is open.
digest: BLAKE3 for record digests, plaintext segment digests, whole-file digests and window hashes. A digest of plaintext is computed on clients only.
algorithmIdentifier: age-v1-x25519;ed25519;blake3
segmentBytes: 33554432
windowBytes: 1048576
```

## Gates

- Native, browser and independent readers read identical fixtures byte for byte, in both directions of writer and reader.
- Randomness, key handling, failure semantics, range access, memory bounds, browser compatibility and maintenance are assessed and written down.
- Seek, truncation, substitution and reordering fixtures fail safely in every reader.
- An external review of the full protocol, including publication, pairing and grants, is finished.

## Decision

```
date: 2026-12-24
frozen: Version 1 is frozen for reading, because real archives depend on it. Everything written before this date is version 1. Every later reader reads it. It grows only by optional fields that older readers ignore; any other change is version 2.
writer: The one production writer is the Rust client core, natively and as WebAssembly in the browser, with binary age v1, detached Ed25519 signatures, BLAKE3 and the canonical encoding of the format document.
identicalFixtures: Met. The native, browser and Go readers run every case of fixtures/manifest.json, and scripts/reader-differential.py compares the native and the Go reader on archives with random damage.
failSafely: Met. The damage, history, hostile and names fixtures cover truncation, substitution, reordering and seeking with equal outcomes in every reader.
assessment: Open. Range access, memory bounds and failure behaviour have tests; the written assessment of randomness, key handling and the maintenance of the libraries is missing.
externalReview: Open. Nobody outside has reviewed the protocol. A finding that needs another format leads to version 2 and never to a changed version 1.
```

## Decision Rules

- The fixtures of this date stay unchanged, and a test compares them with their recorded digests and outcomes.
- Readers for every shipped version stay in every reader release.
- Until the external review is finished, setup and the about view say that the protocol has not been reviewed and that irreplaceable files need another copy.

## Excluded

- Homegrown primitives, silent variants per client, and a server or operator identity as a recipient.
