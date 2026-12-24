# Freshness Witness

## Description

The optional independent mechanism that can support a claim that a head is current: checkpoints cosigned by witnesses that an owner pinned. Without it, no client or reader claims freshness.

## Configuration

```
witnessCount: n, the number of witness keys pinned in signed catalog revisions.
toleratedMalicious: m, the number of witnesses that may be malicious.
threshold: t, the number of cosignatures a [HeadCheckpoint](../archive/HeadCheckpoint.md#head-checkpoint) needs.
```

## Rules

- A configuration is accepted only when t is at least the ceiling of half of n plus m plus one and at most n, where n is the number of witness keys that the revisions up to it pin. Clients refuse to save another one, and a reader rejects a revision that records another one.
- The witness keys and the policy that count are those that the history pins at the verified head. [HeadCheckpoint](../archive/HeadCheckpoint.md#head-checkpoint) states what its signer needs.
- A checkpoint with at least t valid cosignatures supports the claim Verified current as of revision R, cosigned by k of n at time T. When the verified head is newer than revision R, the claim also names that newer revision as verified.
- Fewer than t cosignatures show as freshness unverified, never as current.
- A checkpoint that does not verify, that names another vault, that names another digest at its revision, or that names a revision above the verified head supports no claim. The last shows that the sources lag or replay an old head.
- A witness keeps one checkpoint per vault, trusts the first one it sees, and cosigns a new one only when the history between them verifies.
- Requests to a witness carry no account cookie, token or last-seen revision of the asker, and are not sent together with authenticated requests to the service.
- An independent replica root in another failure domain is also evidence. The reader and clients report the highest verified head across roots and name the roots that lag.

## Scope

v1 verifies checkpoints and cosignatures of the witness keys that signed catalog revisions pin. It ships no witness service and no setting to pin a key, and the absence of a witness is the default.
