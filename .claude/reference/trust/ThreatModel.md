# Threat Model

## Description

What a hostile service, storage provider, endpoint or removed member can observe, suppress, modify and retain, and which of these the product detects or prevents.

## Protects

- Confidentiality of content, names, structure, previews, digests and search text against the service and every storage custodian.
- Authenticity of content and of history: each version, name and grant traces to the owner trust anchor through signatures.
- Detection of rollback and forks as far as [HistoryVerification](../publication/HistoryVerification.md#history-verification) states.
- Tolerance of ordinary failures such as crashes, lost replies, throttling and a damaged object.

## Operator Stances

```
honest: Follows the protocol. Sees only [ObservableMetadata](./ObservableMetadata.md#observable-metadata).
curious: Reads its database, logs and storage. Gains nothing beyond the observable metadata.
compromised: Can serve modified JavaScript to browsers, suppress or reorder requests, present an old or forked history, approve nothing on behalf of the owner, and delete objects that it controls. Clients reject invalid records and pairings. Native clients are not affected by served code. Browser users are, which is why the product recommends native tools for recovery and high assurance.
gone: The reader restores from independent read access and the kit alone.
```

## Hostile Server

```
observes: The visible fields of [ObservableMetadata](./ObservableMetadata.md#observable-metadata).
suppresses: Requests, jobs, pairings and the newest revisions. A client that saw a newer head detects the suppression.
modifies: Nothing undetected. A changed byte fails authentication; a substituted key fails pairing verification.
retains: All ciphertext ever uploaded, including versions that the owner purged.
conversion: Where a person let the server convert a video or a song under [ServerConversion](../media/ServerConversion.md#server-conversion), a hostile server learns the version key of that version and can keep it. It learns nothing of any other version.
remoteDownload: Where a person let the server download a link under [RemoteDownload](../transfer/RemoteDownload.md#remote-download), a hostile server learns the link and the contents, can keep both, and can put other contents in their place. It learns no version key. Where a person let it unzip a ZIP file of the vault, it learns the version key of that version and what is in it.
```

## Hostile Storage

```
observes: Object keys, sizes and times.
suppresses: Whole objects. A missing segment is reported; a missing recent tail of history is detected only against a newer known head or a witness.
modifies: Nothing undetected. Replaced, truncated or reordered objects fail authentication.
retains: Deleted objects and old provider versions.
```

## Hostile Endpoint

```
observes: All plaintext of its grants.
modifies: It can sign valid but harmful changes within its capabilities. Readers validate the tree defensively and history keeps earlier versions.
retains: Everything it decrypted and every key that it held.
```

## Removed Member

```
retains: Content and keys it already held, also what a person downloaded from a shared vault. Revocation protects future writes only.
cannot: Obtain new grants, publish after the revocation revision, or read versions written under a later access epoch.
```

## Rules

- A device that can open a file can copy it. No rule claims otherwise.
- No encryption scheme can force a storage provider to serve a deleted object. The product mitigates loss with replicas in separate failure domains.
- Untrusted upload clients are outside v1. The service cannot prove that a sender encrypted, so every supported sender enforces encryption.

## Actors

[Actors](./Actors.md#actors)
