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

- One production writer is selected before any migration of real data, in a written decision that names the evidence of each gate.
- Readers for every shipped version stay in every reader release.
- Until the external review is finished, setup and the about view say that the protocol has not been reviewed and that irreplaceable files need another copy.

## Excluded

- Homegrown primitives, silent variants per client, and a server or operator identity as a recipient.
