# Archive format, version 1

This document is the published form of the archive format. It is the contract between
every writer and every reader. An independent reader must be implementable from this
document and the fixtures in `fixtures/` alone, without the Rust code.

**Status: version 1 is frozen for reading since 2026-12-24.** Real archives depend on
it. Everything written so far is version 1. Every later reader reads it, whatever it
was written by. Version 1 grows only by optional fields without the critical flag,
which older readers ignore; any other change is version 2, beside version 1. The files
in `fixtures/` that `fixtures/frozen.txt` lists never change, and every reader must
read them with the same outcome.

**The external review of the protocol has not been done.** It is an open gate, as is
the written assessment of the libraries. Keep a second copy, made without this
software, of files that you cannot replace. `FormatQualification` holds the evidence
of each gate.

## 1. Primitives

| Use | Primitive |
| --- | --- |
| Content encryption | [age v1](https://age-encryption.org/v1), binary (not armoured), X25519 recipients |
| Signatures | Ed25519 (RFC 8032), detached, verified with strict rules |
| Digests | BLAKE3, 256-bit output |
| Passphrase protection (kit only) | age v1 scrypt recipient |
| Identifiers | 16 random bytes from the operating system |

Keys are age X25519 identities in their text form (`AGE-SECRET-KEY-1...`) and
recipients in their text form (`age1...`). Every key is generated on a client.

The algorithm identifier string of version 1 is `age-v1-x25519;ed25519;blake3`.

**Strict signature rules.** A signature (R, S) by key A on message M is valid only
when all of these hold, and a reader refuses it otherwise:

1. A and R are canonical point encodings: the y coordinate is below p = 2^255 − 19.
2. Neither A nor R is a point of small order (order dividing 8).
3. S, read as a little-endian integer, is below the group order L.
4. The encoding of [S]B − [k]A equals R, where k = SHA-512(R ‖ A ‖ M) mod L
   (the cofactorless equation).

Plain RFC 8032 verification accepts some signatures that these rules refuse, such
as the identity point as both key and R with S = 0, which verifies for every
message. These rules are ed25519-dalek's `verify_strict` with a canonical key check
added.

## 2. Storage layout

A storage root holds four areas. These prefixes freeze with the format.

| Key | Content |
| --- | --- |
| `archive/bootstrap/<vault id hex>` | The bootstrap record of one vault. |
| `archive/records/<vault id hex>/<random hex>` | Every signed record: revisions, manifests, envelopes, checkpoints, snapshots, inventories. |
| `archive/objects/<vault id hex>/<object id hex>` | Data segments. |
| `archive/derivatives/<vault id hex>/<source version id hex>/<random hex>` | Media sidecars of one source version (section 18). Recovery never reads this area. |

- Hex is lowercase. A record key is 16 fresh random bytes per write attempt and
  derives from nothing else. Readers discover records by listing the records area
  and decoding each record; keys carry no meaning.
- Keys never derive from names, paths, extensions or plaintext digests.
- A server-local store uses the same keys as relative file paths below its root.
- Readers ignore keys whose last component starts with `.` (temporary files of a
  writer).
- Every root that holds objects of a vault is a recovery root and holds the
  bootstrap and every revision.

## 3. Record frame

Every stored object, data segments included, is a record:

```text
offset  size    field
0       8       magic: 44 52 56 52 45 43 0d 0a  ("DRVREC\r\n")
8       2       format version, unsigned big-endian (1)
10      1       record type
11      1       flags, 0 in version 1; any other value is unsupported
12      4       body length L, unsigned big-endian
16      L       body
16+L    1       signature count S (at most 32)
17+L    96*S    signatures: 32-byte Ed25519 public key, then 64-byte signature
```

- A reader checks the magic, then the format version, then the record type, before
  it reads anything else. An unknown version is an *unsupported format* error that
  names the version. An unknown record type in a known version is unsupported.
- The record length must be exactly `17 + L + 96*S`. Trailing bytes are an error.
- The body is at most 64 MiB (`67108864`), except for a data segment, whose body is
  at most the largest segment ciphertext (section 9).
- **Signed message.** Each signature covers the context string, one NUL byte, and
  bytes `0 .. 16+L` of the record (header and body):

  ```text
  "drive-archive:" || <type name> || 0x00 || record[0 .. 16+L]
  ```

- The **digest of a record** is BLAKE3 over all its bytes, signatures included.

| Type | Value | Name | Signatures |
| --- | --- | --- | --- |
| Bootstrap | 1 | `bootstrap` | 1, by the trust anchor |
| Data segment | 2 | `segment` | 0 |
| Version manifest | 3 | `manifest` | 1, by the signing device |
| Catalog revision | 4 | `revision` | 1, by the signing device |
| Snapshot | 5 | `snapshot` | 1, by an owner device (section 17) |
| Replica inventory | 6 | `inventory` | reserved; v1 writers write none |
| Key envelope | 7 | `envelope` | 1, by an owner device |
| Media sidecar | 8 | `sidecar` | 1, by a device that holds derive (section 18); recovery ignores sidecars |
| Head checkpoint | 9 | `checkpoint` | 1 by an owner device, then witness cosignatures |

A reader that finds an inventory or sidecar record counts it and ignores it. A
reader verifies every snapshot against the replay of history (section 17).
Recovery needs none of them in version 1.

## 4. Field encoding

A body is a sequence of fields:

```text
tag     2 bytes, big-endian. Bit 15 = critical flag; bits 0..14 = tag number (1..32767)
length  4 bytes, big-endian
value   length bytes
```

- Tag numbers strictly ascend. A repeated or descending tag number is malformed.
  So each body has exactly one encoding.
- A field with the critical flag whose tag number the reader does not know makes
  the record *unsupported*, when its first signature verifies; else it is damaged. An unknown field without the flag is ignored; it stays in
  the signed bytes.
- Version 1 writers set the critical flag on every field that they write.
- A field that this document marks *optional* may be absent.

Value forms:

| Form | Encoding |
| --- | --- |
| `u64` | exactly 8 bytes, big-endian |
| `i64` | exactly 8 bytes, big-endian two's complement |
| `id` | exactly 16 bytes |
| `digest`, `key` | exactly 32 bytes |
| `sig` | exactly 64 bytes |
| `bytes` | raw |
| `text` | UTF-8 |
| `list` | 4-byte big-endian count N, then N items, each a 4-byte big-endian length and the item bytes |
| `body` | a nested sequence of fields |

Bounds a reader enforces before it allocates: a list has at most 2^20 items, and its
count may not exceed `(value length − 4) / 4`; bodies nest at most 8 deep; every
length fits in what remains.

Known answer: the critical fields `u64` tag 1 = 1, `text` tag 2 = `"a"`,
`list` tag 3 = [`"x"`, `"yz"`] encode as

```text
8001 00000008 0000000000000001
8002 00000001 61
8003 0000000f 00000002 00000001 78 00000002 797a
```

`fixtures/kat/vectors.json` holds this vector and a signed bootstrap record with a
fixed key.

## 5. Bootstrap (type 1)

| Tag | Field | Form |
| --- | --- | --- |
| 1 | vault id | id |
| 2 | trust anchor: the owner signing public key at creation | key |
| 3 | first recovery recipient | text (`age1...`) |
| 4 | its recovery epoch | u64 |
| 5 | archive format version | u64 |
| 6 | identifier of the first catalog revision | id |
| 7 | name key version | text |
| 8 | creation time, Unix seconds | u64 |

The one signature is by the trust anchor. A reader accepts a bootstrap only when the
signing key equals field 2, the signature verifies, and field 2 equals the trust
anchor of the kit. When several sources hold a bootstrap for the vault, they must be
byte-identical; otherwise the roots disagree.

The name key version of version 1 is `nfc-simple-fold/icu4x-2/unicode-16.0.0`.

## 6. Catalog revision (type 4)

The public header:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | vault id | id |
| 2 | revision id | id |
| 3 | revision number, 1 or more | u64 |
| 4 | digest of the predecessor: of the bootstrap record for revision 1, else of revision n−1 | digest |
| 5 | operation ids | list of id |
| 6 | reservation id; all zero when no service reserved | id |
| 7 | signer device id | id |
| 8 | scope id | id |
| 9 | access epoch | u64 |
| 10 | recovery epoch | u64 |
| 11 | digests of every manifest that it references anew | list of digest |
| 12 | authority entries (section 6.1) | list of body |
| 13 | catalog key envelopes (section 6.2) | list of body |
| 14 | continuation, *optional* (section 6.3) | body |
| 15 | creation time, Unix seconds | u64 |
| 16 | encrypted body: age ciphertext of the revision body (section 6.4) for the catalog key of (scope, access epoch) | bytes |

### 6.1 Authority entry

| Tag | Field | Form |
| --- | --- | --- |
| 1 | kind | u64 |
| 2 | content | bytes (a body, below) |
| 3 | signer key | key |
| 4 | signature | sig |

The signature is Ed25519 by the signer key over

```text
"drive-archive:authority:" || <kind name> || 0x00 || content
```

| Kind | Name | Content fields |
| --- | --- | --- |
| 1 | `grant` | 1 vault id (id), 2 grant id (id), 3 device id (id), 4 device signing key (key), 5 device unwrapping recipient (text), 6 scope id (id), 7 capabilities (u64), 8 access epoch (u64), 9 expiry revision, 0 = none (u64), 10 expiry time, 0 = none (u64), 11 label, age ciphertext for the vault catalog key (bytes) |
| 2 | `revocation` | 1 vault id, 2 grant id |
| 3 | `recovery-pin` | 1 vault id, 2 recovery epoch (u64), 3 recipient (text) |
| 4 | `successor-owner-key` | 1 vault id, 2 new owner key (key) |
| 5 | `witness-key` | 1 vault id, 2 witness key (key) |
| 6 | `witness-policy` | 1 vault id, 2 tolerated malicious m (u64), 3 threshold t (u64) |

Capability bits: read 1, contribute 2, manage 4, derive 8, verify 16. Other bits
are invalid.

### 6.2 Catalog key envelope

| Tag | Field | Form |
| --- | --- | --- |
| 1 | scope id | id |
| 2 | access epoch of the catalog key | u64 |
| 3 | envelope | body |

An **envelope** body: 1 recipient kind (u64: 1 recovery recipient, 2 scope access
key), 2 recipient epoch (u64: the recovery epoch, or the access epoch), 3 ciphertext
(bytes): age ciphertext, for the recipient, of the text form of the wrapped age
identity.

The revision that introduces a catalog key carries its envelope for the recovery
recipient. A reader learns each catalog key from the first revision in the chain
whose envelope its keys open, or from a key envelope record (type 7) whose owner
digest is that revision and whose key opens the encrypted body of that revision.
Only an owner device writes these envelopes, and only for the scope and the access
epoch of the revision that carries them (section 7, rule 3).

A revision that starts an access epoch carries the next epoch in header field 9 and
encrypts its body with the new catalog key. The rotation adds no record type and no
recipient kind. The remaining grants are not issued again: the access epoch in a grant
is the epoch at which it was recorded, not a limit. The scope access keys of the new
epoch reach devices outside the archive, so a recovery reader needs only the recovery
recipient.

### 6.3 Continuation

1 abandoned head number (u64), 2 abandoned head digest (digest).

Only an owner device resolves a fork: a revision that carries a continuation is
valid only when its signer holds the manage capability (section 7, rule 3).

### 6.4 Revision body (encrypted)

| Tag | Field | Form |
| --- | --- | --- |
| 1 | operations | list of body |
| 2 | storage roots, *optional*: each 1 target id (id), 2 kind `local` or `s3` (text), 3 location hint, never credentials (text) | list of body |

An operation:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | kind | u64 |
| 2 | node id | id |
| 3 | parent id, *optional* | id |
| 4 | name: the exact name bytes, *optional* | bytes |
| 5 | version id, *optional* | id |
| 6 | manifest digest, *optional* | digest |
| 7 | modification time of a folder, nanoseconds since the Unix epoch, *optional* | i64 |
| 8 | flags; bit 0 = node in the reserved system area | u64 |
| 9 | placement policy, *optional* | bytes |

| Kind | Operation | Uses | Needs |
| --- | --- | --- | --- |
| 1 | create the root | node | manage, revision 1 only |
| 2 | create a folder | node, parent, name, mtime, flags | contribute |
| 3 | create a file with its first version | node, parent, name, version, manifest, flags | contribute |
| 4 | add a version; it becomes current | node, version, manifest | contribute |
| 5 | rename | node, name | contribute |
| 6 | move | node, parent | contribute |
| 7 | move to trash | node | contribute |
| 8 | restore from trash, to the original parent or to the given parent | node, parent? | contribute |
| 9 | restore a version: the named retained version becomes current; no data is copied | node, version, manifest | contribute |
| 10 | purge a node with every version and every descendant, or one version when a version is given | node, version? | manage |
| 11 | set the placement policy of a folder | node, placement | manage |

A placement policy names storage targets for the new versions in the folder and below
it. It is UTF-8 text: 1 to 16 target identifiers in the order of preference, each at most
64 bytes, without white space or control characters, and each followed by one line feed. A
single line feed is a policy that names none: the folder follows the one above it. Bytes
of another form name none either. The policy is for clients that write; a reader keeps the
bytes and restores the same without it.

Purging the current version leaves the file without a current version. A purged
node is gone: no later operation may name it, and it never restores.

A revision that adds a storage root needs a signer that holds manage, as an operation
that needs manage does. This rule is stricter since 2026-12-24 as well: every writer
before that date added storage roots only in revision 1, by the owner device.

Every manifest digest in an operation must be in header field 11. A revision that
breaks this, whose signer lacks the capability for one of its operations or for its
storage roots, or whose
body does not open with the catalog key of its epoch or does not decode, has an
**invalid body** (section 7, rule 8). An operation that breaks a tree rule (unknown node, a cycle, a
reused identifier, an operation on the root) is skipped and reported as an anomaly;
the rest of the revision applies. In detail:

- An operation on the root, other than its creation, is skipped, whatever its kind.
- A new file or version needs a version id and a manifest digest. A version id is
  used once in the whole vault: a purge does not free it.
- A move, and a restore from trash, need a target folder that exists and is not
  purged, and that is not the node itself or below it.
- A skipped operation changes nothing: it leaves no node and no version behind.

Every command that reads the catalog says how many operations were skipped, on a
line `N catalog operations break a rule and were skipped` (`1 catalog operation
breaks a rule and was skipped`). They do not change the exit code.

## 7. History verification

1. The **initial authority** is: owner key = trust anchor; recovery pins = {bootstrap
   epoch: bootstrap recipient}; no grants; no witnesses.
2. Revision 1 must have the revision id that the bootstrap names, and its predecessor
   is the digest of the bootstrap record. Its scope id becomes the vault scope.
3. A candidate for revision n+1 on a verified revision n must:
   - name the same vault, number n+1 and the digest of revision n;
   - have the vault scope (folder scopes are not in version 1);
   - verify its one signature;
   - apply its authority entries in order, each with a valid signature by the owner
     key valid at that point (a successor owner key takes effect for the entries
     that follow it); a revocation names a known grant; a recovery epoch is never
     pinned to two recipients; a witness policy needs
     `t ≥ ceil((n + m + 1) / 2)` and `t ≤ n`, with n the pinned witness keys;
   - name a recovery epoch that is pinned;
   - be signed by a device that holds, after this revision's authority entries, a
     grant for the vault scope whose device id and signing key equal the signer,
     recorded at or before n+1, not revoked before n+1 (a revocation recorded in
     revision r invalidates records after r), and not expired;
   - have the access epoch of revision n, or that epoch plus one (revision 1 has any
     epoch); each catalog key envelope that it carries names its own scope and access
     epoch;
   - hold the manage capability if it has authority entries, a continuation, catalog
     key envelopes, or another access epoch than revision n.
4. The verified revisions form a tree below the bootstrap. Each leaf is a branch head.
   A head is **abandoned** when a revision on any branch carries a continuation that
   names its number and digest and that **counts** against it. A removed owner device
   can still sign on the revisions from before its removal, so a continuation counts
   only when its signer is also an owner device for the branch that it gives up:
   - F is the last revision that both branches share, and H is the abandoned head. A
     grant of the state after F **stands** when a revision number H+1 on H, created at
     the time of H, could still use it: H's branch did not revoke it.
   - Take the revisions after F on the branch of the continuation in order. When the
     signer of one holds manage there through a grant that stands, every grant that
     this revision records stands too. No other grant does.
   - The continuation counts when its signer holds manage through a grant that stood
     before the revision that carries it.

   A continuation that does not count abandons nothing, and its revision stays valid.
   When two owner devices removed each other, neither can give up the other branch: a
   third owner device can, or the owner names a branch.
   When no source holds the abandoned branch, no reader can tell what it said; a client
   compares the continuation with the removals that it verified before. One remaining
   head is the history. Several remaining heads are a **fork**: a reader stops and
   reports every branch, unless the owner names one. A reader never picks a branch by
   length or object time.

   Three of these rules are stricter since 2026-12-24: which continuation counts, that
   an access epoch goes up by one at most, and that only an owner device starts one or
   writes catalog key envelopes. They change what a reader makes of forged histories
   only. No writer before that date published a continuation, a second access epoch or
   a catalog key envelope after revision 1, so every archive from before reads as it
   did. A writer since then follows the rules, and what an owner device decided before
   it was removed itself still counts. The fixtures `continuation-*`, `epoch-*`,
   `catalog-key-by-contributor` and `snapshot-start-false-epoch` hold both sides.
5. A record that names a revision number above the highest verified branch head is a
   **gap**: missing revision. This holds for every revision record of the vault whose
   fields decode, also when its signature does not verify.
6. Valid signatures and authenticated encryption never prove that a head is the
   latest. Without a checkpoint, a reader claims only the *latest visible verified
   revision in the given sources*.
7. A record in the records area that does not parse, or whose own signature does not
   verify, is **damaged ciphertext**, unless another source holds a good record under
   the same key. Snapshots, inventories, sidecars and checkpoints are left out,
   because they change no restore: a reader only mentions them. The kind counts only
   when the magic of the frame is intact.
8. The tree and the choice of the history depend on the headers alone, never on what a
   key opens. When the selected history holds a revision with an invalid body (section
   6.4), it ends before that revision for the catalog, and the outcome includes a
   missing revision (21); a critical field or an operation kind that the reader does not
   know is an unsupported format instead. An owner device repairs this with a
   continuation on the revision before, which abandons the branch with the invalid body.

## 8. Version manifest (type 3)

Public part:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | vault id | id |
| 2 | version id | id |
| 3 | signer device id | id |
| 4 | scope id | id |
| 5 | access epoch | u64 |
| 6 | recovery epoch | u64 |
| 7 | segments, in file order: each 1 object id (id), 2 ciphertext length (u64), 3 ciphertext digest: BLAKE3 of the whole segment record (digest) | list of body |
| 8 | version key envelopes (envelope bodies, section 6.2), for the scope access key and for the recovery recipient | list of body |
| 9 | algorithms: `age-v1-x25519;ed25519;blake3` | text |
| 10 | secret part: age ciphertext of the body below, for the version key | bytes |

The **version key** is a fresh age X25519 identity per version. A reader opens it
with an envelope that its keys open, or with a key envelope record (type 7) whose
owner digest is the manifest digest and whose key opens the secret part.

Secret part:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | segments: each 1 plaintext length (u64), 2 plaintext digest (digest) | list of body |
| 2 | original size | u64 |
| 3 | whole-file digest of the plaintext | digest |
| 4 | window size in bytes: a power of two from 4096 to 16 MiB; production writers use 1 MiB | u64 |
| 5 | window hash index: the BLAKE3 digest of each window of plaintext, concatenated; the last window may be short | bytes |
| 6 | source modification time, nanoseconds since the Unix epoch | i64 |
| 7 | content type hint, may be empty | text |

A reader rejects a manifest when:

- the two segment lists differ in length;
- a plaintext length exceeds 32 MiB, or a segment of a non-empty file is empty;
- the plaintext lengths do not add up to the size;
- an empty file has segments or a digest other than the digest of empty input
  (`af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262`);
- the window index length is not 32 × ceil(size / window size).

A manifest is valid only when its signer held a contribute grant at the revision that
committed it (the revision whose operation created the version), when it names the
version id of that operation, and when its scope is the vault scope. A manifest that
breaks one of these rules is damaged. The manifest becomes part of history only
through a revision that binds its digest. When no record has that digest but another
manifest record that can be decoded names the version, the manifest is damaged; else it
is a missing object.

## 9. Data segment (type 2)

The body is binary age v1 ciphertext of the plaintext segment, encrypted for the
version key in one fresh age operation. There are no signatures. A segment is
bound to its place by the manifest:

1. the record length equals the manifest ciphertext length, and BLAKE3 of the whole
   record equals the manifest ciphertext digest;
2. the age ciphertext decrypts with the version key;
3. the plaintext length and BLAKE3 equal the secret part of the manifest;
4. after the last segment, the whole-file digest equals the manifest.

A segment holds at most 32 MiB of plaintext. Its body is at most
`32 MiB + (512 + 1) × 16 + 65536` bytes. Writers in production use 32 MiB segments;
smaller segments are valid.

**Sparse reads.** To read a range, a reader decrypts only the segments that cover the
windows that the range touches (age seeks by 64 KiB chunk and authenticates each
chunk), and checks each whole window against the window hash index before it
returns any byte of it.

## 10. Key envelope (type 7)

1 vault id (id), 2 owner digest: the manifest or revision that owns the key (digest),
3 envelope (body, section 6.2), 4 signer device (id). One signature by an owner
device. Recovery key rotation writes them. Several can name one owner digest and one
recipient, and one of them can hold a wrong key: whoever can write to a source can put
it there. A reader tries each of them, in any order, until a key opens what the owner
digest names, and passes over the others.

## 11. Head checkpoint (type 9)

1 vault id (id), 2 revision number (u64), 3 revision digest (digest), 4 time, Unix
seconds (u64), 5 signer device (id). The first signature is by an owner device: a
device whose grant held manage at the revision that the checkpoint names and at its
time. For a number above the verified head, the grants at the head decide, with that
number: a grant revoked at or before the head no longer counts. Each further signature is a cosignature over the
same message by a witness key that a signed revision pinned. A checkpoint with at
least t valid cosignatures supports the claim *verified current as of revision R,
cosigned by k of n at time T*. Fewer show freshness as unverified. A checkpoint
whose revision is above the verified head shows that the sources lag or replay an old
head: missing revision.

## 12. Recovery kit

One UTF-8 text file: a readable header, then the key block between the lines
`-----BEGIN DRIVE RECOVERY KEY-----` and `-----END DRIVE RECOVERY KEY-----`. The
block is standard base64 (with padding, any whitespace ignored) of:

```text
protection  1 byte: 0 plain, 1 passphrase
payload     plain: the kit body; passphrase: age scrypt ciphertext of the kit body
checksum    the first 16 bytes of BLAKE3(protection || payload)
```

A writer uses at most 2^22 as the scrypt work. A reader does that much on every
computer, and calls more an unsupported format, never a wrong passphrase.

A checksum mismatch means a damaged or mistyped kit and must say so. Kit body:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | kit format (1) | u64 |
| 2 | vault id | id |
| 3 | trust anchor | key |
| 4 | recovery epoch that the kit opens | u64 |
| 5 | recovery identity, text form | bytes |
| 6 | archive format versions that the kit was made for, each 8 bytes big-endian | list |
| 7 | location hints, never credentials (below) | list of text |
| 8 | creation time, Unix seconds | u64 |
| 9 | the complete bootstrap record of the vault, *optional*, without the critical flag | bytes |

A location hint of an S3 bucket is `s3://<bucket>/<prefix> at <endpoint>, region
<region>`; the part from ` at ` on may be absent. Every other hint is a folder. The
readable header repeats the hints under `Where the files are`, also when a
passphrase protects the key block. Control characters in a hint are escaped there,
and a hint never writes a line that looks like the begin line. Kits from before
2026-12-24 may name the address of the service instead. A reader lists the hints of
the kit in `inspect`, and when no source gives the vault, on lines `location in the
kit: <hint>`, and says that they can be out of date. `inspect` also lists the storage
roots of the catalog (section 6.4).

Field 9 came later. Older kits do not have it and stay valid, and older readers
ignore it (section 4). A reader uses it when no source holds a bootstrap that
verifies and at least one source holds records of the vault. It checks the copy as it
checks the object, goes on with every command, and reports the lost object: missing
objects, or damaged ciphertext when damaged copies exist.

With several sources, a reader tries the bootstrap of each. A copy that does not
verify with the kit is mentioned and not used. Two copies that both verify and differ
are conflicting histories.

The kit opens a vault only when its trust anchor equals the bootstrap's and its
identity's recipient equals the recipient that the history pins for its epoch.

## 13. Names

A name is the exact UTF-8 bytes that the source gave. It is valid when it is valid
UTF-8, not empty, at most 255 bytes, has no `/` and no NUL, and is not `.` or `..`.
Readers validate every name and refuse to restore an entry with an invalid name, and
its subtree.

The **collision key** is Unicode NFC, then Unicode simple case folding
(`CaseFolding.txt` statuses C and S) without any locale. It detects collisions and
never replaces a stored name.

## 14. Reader outcomes

| Exit | Outcome |
| --- | --- |
| 0 | complete |
| 2 | usage |
| 10 | wrong key |
| 11 | insufficient access |
| 12 | unsupported format |
| 20 | missing objects |
| 21 | missing revision |
| 22 | damaged ciphertext |
| 23 | conflicting histories |
| 30 | incomplete restore |
| 31 | destination problem |

Exit 0 means that no other outcome applies. When several outcomes apply, the exit
code is the one that comes first in this list: 2, then 10, 11, 12, 20, 21, 22, 23,
30 and 31.

An object is **damaged** only when every copy that exists was read and fails, and
**missing** only when every source answered that it has none. When no good copy was
found and a source could not be read, because of the network or a permission, the
outcome is insufficient access: the copy there may be good.

## 15. Restore output

- A restore of one path (`--path`) writes the selected folder or file at the output
  root under its own name. With the trash included, it also restores the trashed
  items whose original folder is the selected folder or below it. A `--path` that
  names something in trash restores into `Restored trash/` and needs
  `--include-trash`; without it the outcome is usage. When a live entry and one in
  trash have the same path, the path names the live one.
- `--version N` with `--path` of a file restores only the version that revision N
  committed. With `--path` of a folder, `/` included, it restores the folder and the
  folders below it, and of each file only the version that revision N committed; files
  without one are left out. The trash is included only with `--include-trash`. When
  nothing selected has such a version, or without `--path`, the outcome is usage. The current version keeps the name of the file, a retained one gets its
  name of the next rule. When revision N committed several versions of the file, the
  last one is restored.
- When the destination did not show that a path longer than 260 characters works, or
  Windows rules are forced, the reader names every longer full path before it writes
  the first file. It still tries to write them.
- Retained versions restore next to the current version as `<base> (rev N)<ext>`,
  where N is the revision that first committed the version, also when a version
  restore made it current again later, and `<ext>` starts at the last period that is
  not the first character: `a.tar.gz` gives `a.tar (rev 3).gz`.
- Trash restores into `Restored trash/` at the output root. A node that is itself in
  trash gets an entry there, unless its folder is also in trash, directly or through
  a folder above: then it restores at its place inside that folder, with everything
  else that the folder holds.
- The reader keeps these names at the output root for itself: `.drive-restore`,
  `restore-name-map.json`, `Unverified salvage` and, when trash is included,
  `Restored trash`. A vault entry with such a name collides: it gets ` ~N`, whatever
  the collision policy, and an entry in the name map.
- A suffix never makes a name longer than 255 bytes. When base, suffix and extension
  do not fit, the base loses whole characters from its end, down to one; when that is
  not enough, the extension loses characters from its end. The rule of section 13 for
  valid names is checked on the stored name only.
- Names that collide on the destination, or break its rules, get written names:
  under Windows rules each of `< > : " / \ | ? *` and controls 1–31 becomes `_`; a
  final character that is a period or a space becomes `_` (only that character); a reserved base name (`CON PRN AUX NUL
  COM1-9 LPT1-9` and the superscript forms `¹ ² ³`, compared case-insensitively before
  the first period) gets `_` appended. A remaining collision gets ` ~N` before the
  extension, with the smallest free N. Entries are processed in the order of their
  stored name bytes.
- Forcing Windows rules on a destination also makes its names case-insensitive and
  normalization-insensitive: two entries collide when their collision keys (section
  13) are equal. Collisions inside the restored set always get ` ~N`. A collision
  with an entry that already exists in the output follows the collision policy,
  which skips by default. What an earlier run of the reader wrote for the same
  version is not such an entry while its size and digest are right. When they are
  not, the file was changed since: it stays, the restore is incomplete, and only the
  overwrite policy replaces it.
- `restore-name-map.json` at the output root lists every entry whose written path is
  not its original name, retained versions and restored trash included. It is
  written only when it has entries:

  ```json
  {
    "format": "drive-restore-name-map/1",
    "entries": [
      {
        "writtenPath": "Documents/notes (rev 15).md",
        "originalName": "notes.md",
        "originalNameBase64": "bm90ZXMubWQ=",
        "reason": "retained version from revision 15"
      }
    ]
  }
  ```

  `writtenPath` is relative to the output root with `/` between names.
  `originalName` is the stored name, with invalid UTF-8 replaced, and
  `originalNameBase64` holds its exact bytes. `reason` is free text. Readers may add
  other fields. A later restore into the same output keeps the entries that it did
  not write again, and removes the entry of a path that it wrote under its own name. A
  file with this name that is no name map is never replaced; the names are then not
  recorded, which is a destination problem.
- `.drive-restore/journal` records the probe, the durable segments and the finished
  entries. Its form belongs to each reader and is not part of this format.

## 16. Reader interface

The conformance fixtures run every reader with the same arguments, so these
conventions are part of conformance.

- `--key-file <file>` names the kit. Key material is never accepted as an argument
  or an environment variable.
- `--passphrase-file <file>` holds the passphrase of a protected kit on its first
  line, without the line ending. Without it, a reader asks on the terminal. A reader
  that has no terminal exits with 2.
- `--source <dir>` is repeatable. Each source is a storage root or a replica of one.
- `--branch <hex>` follows, at a fork, the branch whose path from the bootstrap holds
  a revision whose digest starts with these hex digits. At least 8 digits are needed,
  and they must select exactly one of the heads that no continuation abandoned.
  Otherwise the outcome is usage (2), also without a fork, and the message lists the
  heads.
- `--revision <n>` reads the catalog as revision n left it. When n is above the head,
  nothing is read or written: the outcome is a missing revision (21) when a record or
  the given checkpoint names a number of n or more, else usage (2). The message names
  the highest available revision.
- `--from-snapshot <n>` starts at a snapshot (section 17.1).
- A selection that names nothing (`--path`, `--version`) is usage (2) and creates
  nothing in the output.
- A restore without the trash says how many items it left there. The exit code stays.
- In everything a reader prints, control characters (C0, C1 and DEL), line and
  paragraph separators and bidirectional controls in names are escaped as `\u{1b}`,
  with the code point in hex. Written names, the name map and the catalog export stay
  exact.
- `--checkpoint <file>` names a saved head checkpoint (section 11). The owner asked
  for this check, so its failure is an outcome: damaged ciphertext when the
  checkpoint does not verify or is not by an owner device, conflicting histories when
  it names another vault. A reader checks the checkpoints in the archive the same
  way, but ignores those that do not verify, are not by an owner device or name
  another vault. The others count: one above the head is a missing revision.
- The name key version names Unicode 16.0.0. NFC is stable, so the NFC tables of a
  later Unicode version give the same result for every character assigned in 16.0.0.
  Case folding uses the simple (C and S) mappings of CaseFolding.txt of 16.0.0
  exactly, never a full fold or a platform's case-insensitive comparison.


## 17. Snapshot (type 5)

A snapshot is an encrypted image of the whole namespace at one revision of the
history, signed by an owner device, so that a later reader could start from it
instead of replaying every revision. Version 1 prunes no history, so a reader
always has the revisions that a snapshot reproduces: it verifies the snapshot
against its own replay and reports the result. A snapshot changes what a reader
restores only when the owner asks for it (section 17.1), and one that fails
verification changes no exit code.

Public part:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | vault id | id |
| 2 | revision number N | u64 |
| 3 | digest of revision N | digest |
| 4 | signer device id | id |
| 5 | creation time, Unix seconds | u64 |
| 6 | scope id | id |
| 7 | access epoch of the catalog key that encrypts the image | u64 |
| 8 | authority: every authority entry of revisions 1 to N, in history order; each a body of 1 revision number (u64) and 2 the authority entry (body, section 6.1) | list of body |
| 9 | manifest digests of every version in the image, in ascending byte order, without repeats | list of digest |
| 10 | encrypted image: age ciphertext of the image body for the catalog key of (scope, access epoch) | bytes |
| 11 | envelope of that catalog key for the recovery recipient (envelope body, section 6.2), *optional*, without the critical flag | body |

Field 11 came later; older snapshots do not have it. The one signature is by the
signer device. The image body:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | nodes: every node of the catalog after revision N that is not purged, in ascending byte order of node id | list of body |

A node:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | node id | id |
| 2 | kind: 1 root, 2 folder, 3 file | u64 |
| 3 | parent id, absent for the root | id |
| 4 | name, the exact stored bytes, absent for the root | bytes |
| 5 | flags: bit 0 = node in the reserved system area; other bits 0 | u64 |
| 6 | modification time from the operation that created the node, *optional* | i64 |
| 7 | versions that are not purged, in the order that revisions committed them; each 1 version id (id), 2 manifest digest (digest), 3 number of the revision whose operation created the version (u64) | list of body |
| 8 | current version id, *optional* | id |
| 9 | trash, *optional*, when the node itself is in trash: 1 number of the revision that moved it to trash (u64), 2 its parent at that time (id) | body |
| 10 | placement policy, *optional*, of a folder | bytes |

A node in trash keeps its parent in field 3. A restore from trash clears field 9.
An optional field that has no value is absent; nothing is encoded as empty.

A reader verifies a snapshot in this order and reports the first failure:

1. Field 1 is the vault, and revision N is on the selected history with the digest
   in field 3. A snapshot of another branch or above the head is *not applicable*.
2. The signature verifies with the key of the device in field 4, and that device
   holds the manage capability for the vault scope at revision N, under the rules
   of section 7.
3. Field 8 equals the authority entries of revisions 1 to N, with their numbers.
4. The catalog key of field 6 and 7 opens field 10. A reader without that key
   reports that it cannot open the image.
5. The image body equals, byte for byte, the image that the reader builds from its
   own replay at revision N, and field 9 equals the manifest digests of that image.

A snapshot that passes is reported as matching the replay. One that fails is
reported with its step and ignored.

### 17.1 Restore from a snapshot

One lost revision makes every later one unreachable. `--from-snapshot <N>` then
starts the history at the snapshot of revision N. A reader never does this by itself.
When the history has no unresolved fork, it checks every snapshot whose revision is
above the verified head, and names each usable one as a missing revision, with the
words `--from-snapshot N`. A snapshot is usable when all of this holds:

1. Field 1 is the vault and N is above the verified head. When the sources hold
   revision records of the vault with number N whose signature verifies, one of them
   has the digest of field 3.
2. The entries of field 8 have ascending revision numbers from 1 to N (equal numbers
   may follow each other). The first is a grant of revision 1, and its scope is the
   vault scope and equals field 6. Starting from the initial authority of section 7,
   which the kit authenticates, every entry applies under rule 3 of section 7. The
   entries up to the verified head equal those of the verified history.
3. The signature verifies, and the signer holds manage after these entries at
   revision N and the time of field 5.
4. A key opens field 10: the one in field 11, or one of (field 6, field 7) in a
   catalog key envelope of any revision record or in a key envelope record. A wrong
   key can only fail to decrypt.
5. The image is well formed: exactly one root; every other node names a folder of the
   image as its parent, without a cycle; node and version ids are unique; the current
   version is one of the versions; revision numbers are 1 to N. Encoded again, it gives
   the same bytes, and its manifest digests equal field 9. The original parent of a
   node in trash may be absent from the image.

The history then starts with revision N as the snapshot describes it, in the access
epoch of field 7, and revisions after N continue from it under section 7. A manifest that a version of the image names
is checked as always, with the authority at the revision that committed it; the expiry
time of a grant is left out, because the time of that revision may be lost. The outcome
always includes a missing revision (21) with the words `restored from the snapshot of
revision N; history incomplete`. N at or below the verified head, N without any
snapshot, and a history with an unresolved fork are usage (2). When no snapshot of revision N is usable, the outcome is
damaged ciphertext (22), and usable ones with different images are conflicting
histories (23); nothing is written then. `--revision` below N is usage (2).

A snapshot proves what an owner device signed. When that device was removed after
revision N, and the revision that says so is lost, no reader can tell.

## 18. Media sidecar (type 8)

A sidecar is an encrypted derivative of one file version: a placeholder, a
thumbnail, a preview, a poster, a playback proxy in pieces or a search index
fragment. It lives in the
derivative area of its source version, never in the records area, and no recovery
reader reads it: the original stays recoverable when every derivative is missing.

Public part:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | vault id | id |
| 2 | sidecar id | id |
| 3 | source version id | id |
| 4 | manifest digest of the source version | digest |
| 5 | recipe identifier, such as `image-thumbnail` | text |
| 6 | recipe version | u64 |
| 7 | output role: `placeholder`, `thumbnail`, `preview`, `poster`, `proxy`, `proxy-piece`, `proxy-low`, `proxy-low-piece`, `scrub`, `index` or `upload-preview` | text |
| 8 | provisional: 1 when bound to a pending upload (section 18.4), else 0 | u64 |
| 9 | signer device id | id |
| 10 | creation time, Unix seconds | u64 |
| 11 | job key: the stable key of the job that made it | digest |
| 12 | rendition key envelopes (envelope bodies, section 6.2) | list of body |
| 13 | secret part: age ciphertext of the body below for the rendition key | bytes |

The **rendition key** is a fresh age X25519 identity per sidecar, wrapped for the
scope access key (recipient kind 2). The one signature is by the signer device.

Secret part: 1 content type (text), 2 width in pixels (u64), 3 height in pixels
(u64), 4 payload (bytes).

A client shows a sidecar only when the signature verifies; the signer holds read and
derive for the vault scope at the client's verified head and has never been
revoked; fields 3 and 4 name a version of its catalog with that manifest; and the
recipe version is not older than the client's current recipe. A sidecar from a
revoked device is never shown, whenever it was made.

### 18.1 Playback proxy

A playback proxy (recipe `video-proxy`) is a smaller copy of a video: an MP4 file
with its index first, cut into pieces so that a seek reads and authenticates only
the pieces that it touches. Each piece is a sidecar of its own with the role
`proxy-piece`, whose payload is the next bytes of the file, at most 2 MiB
(2,097,152 bytes). The pieces are published first. One sidecar with the role
`proxy` then names them; its content type, width and height are those of the
video, and its payload is this body:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | duration in milliseconds, 0 when unknown | u64 |
| 2 | pieces in the order of the file | list of body |

Piece body: 1 digest of the complete record of the piece (digest), 2 length of its
payload in bytes (u64), from 1 to 2,097,152.

A list with no pieces says that the original plays well as it is. A client checks
the `proxy` sidecar as above. It then checks each piece before it uses a byte of
it: the digest of the record equals the one in the list, the record passes the same
check as every sidecar, its role is `proxy-piece`, and its payload has the length
in the list. A piece that no shown `proxy` sidecar names is never used.

The copy for a slow connection (recipe `video-proxy-low`) has the same form, with the
role `proxy-low` in the place of `proxy` and `proxy-low-piece` in that of
`proxy-piece`.

### 18.2 Scrub sheet

A scrub sheet (recipe `video-scrub`, role `scrub`) holds small pictures of a video
at even steps, in one JPEG. Its content type is that of the picture, its width and
height are those of one small picture, and its payload is this body:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | duration in milliseconds | u64 |
| 2 | step from one picture to the next in milliseconds, above 0 | u64 |
| 3 | pictures in one row, from 1 to 10 | u64 |
| 4 | pictures in the sheet, from 1 to 100 | u64 |
| 5 | the sheet: the pictures from left to right, row by row | bytes |

A sheet with zero pictures and no bytes says that the video does not tell its length.

### 18.3 Index fragment

An index fragment (recipe `content-index`, role `index`) holds what a device
extracted from the content of the version, for a search on the clients. Its content
type is `application/x-drive-index`, its width and height are 0, and its payload is
this body of at most 262144 bytes:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | 1 when the file holds more than the fragment, else 0 | u64 |
| 2 | the fields, at most 32 | list of field bodies |

A field body has the name of the field as tag 1 and its value as tag 2, both UTF-8.
The value of the field `text` is the distinct words of the file in the order of their
first place, with one space between two. A fragment without fields says that nothing
could be read. A reader of the archive needs none of this and ignores the record.

### 18.4 Preview of a pending upload

A sidecar with field 8 = 1 is no derivative of a version and no object of the archive: a
service keeps it only while the upload is open, and no reader ever meets it in the
storage. Its recipe and its role are `upload-preview`, its version is 1. Field 3 is the
id of the version that the upload will make. Field 4 is not the digest of a manifest but
the BLAKE3 digest of the 23 ASCII bytes `drive-pending-upload:v1` followed by the 16 bytes of the
operation id of the upload. Field 11 is the BLAKE3 digest of the operation id. Its content type is
`application/x-drive-upload-preview`, its width and height are those of the picture, and
its payload is this body:

| Tag | Field | Form |
| --- | --- | --- |
| 1 | operation id | id |
| 2 | folder id | id |
| 3 | name of the file | text |
| 4 | size of the file in bytes | u64 |
| 5 | a JPEG picture of at most 320 pixels on the longer edge and 163840 bytes | bytes |

A client shows it only as the provisional preview of a file that is not saved: the signer
holds read, contribute and derive at the verified head and has never been revoked, field 4
belongs to the operation id in the payload, and the catalog does not have the version of
field 3. A sidecar with field 8 = 1 is never shown for a version, whatever it names.
