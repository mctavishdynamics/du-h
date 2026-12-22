//! Verification of snapshots against the replay of history (format section
//! 17). Version 1 keeps the whole history, so a snapshot is never the basis
//! of a restore: a reader reports whether each one matches its replay.

use crate::archive::Archive;
use crate::catalog::{Catalog, CatalogKeys, KeyRing};
use crate::crypto;
use crate::history::History;
use crate::model::{caps, OpenedSnapshot, Snapshot};
use crate::Digest;

/// What the verification of one snapshot found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotResult {
    Matches,
    /// Not of the selected history.
    NotApplicable(String),
    /// The signature, signer or authority does not verify.
    Invalid(String),
    /// No key of the reader opens the image.
    CannotOpen(String),
    /// The image or its manifest list differ from the replay.
    Differs(String),
}

#[derive(Clone, Debug)]
pub struct SnapshotReport {
    pub number: u64,
    pub digest: Digest,
    pub result: SnapshotResult,
}

impl SnapshotReport {
    /// The line that readers print; the phrases are part of conformance.
    pub fn line(&self) -> String {
        let n = self.number;
        match &self.result {
            SnapshotResult::Matches => format!("snapshot of revision {n} matches the replay"),
            SnapshotResult::NotApplicable(r) => {
                format!("snapshot of revision {n} is not applicable: {r}")
            }
            SnapshotResult::Invalid(r) => format!("snapshot of revision {n} does not verify: {r}"),
            SnapshotResult::CannotOpen(r) => {
                format!("snapshot of revision {n} cannot be opened: {r}")
            }
            SnapshotResult::Differs(r) => {
                format!("snapshot of revision {n} does not match the replay: {r}")
            }
        }
    }
}

/// Verifies every snapshot of the archive against the selected history.
pub fn verify_all(archive: &Archive, history: &History, keyring: &KeyRing) -> Vec<SnapshotReport> {
    let mut out: Vec<SnapshotReport> = archive
        .snapshots
        .iter()
        .map(|s| SnapshotReport {
            number: s.snapshot.number,
            digest: s.digest,
            result: verify(archive, history, keyring, s),
        })
        .collect();
    out.sort_by(|a, b| a.number.cmp(&b.number).then(a.digest.cmp(&b.digest)));
    out
}

fn verify(
    archive: &Archive,
    history: &History,
    keyring: &KeyRing,
    opened: &OpenedSnapshot,
) -> SnapshotResult {
    let s = &opened.snapshot;
    // 1. The revision is on the selected history.
    if s.vault_id != archive.bootstrap.vault_id {
        return SnapshotResult::NotApplicable("it names another vault".into());
    }
    let chain: Vec<_> = history.chain.iter().map(|&i| &history.nodes[i]).collect();
    let Some(node) = chain.iter().find(|n| n.number == s.number) else {
        return SnapshotResult::NotApplicable(format!(
            "revision {} is not in the verified history",
            s.number
        ));
    };
    if node.digest != s.revision_digest {
        return SnapshotResult::NotApplicable(format!(
            "revision {} of the history has another digest",
            s.number
        ));
    }
    // 2. The signer is an owner device at that revision.
    let bits = node
        .state
        .capabilities(s.signer_device, &opened.signer_key, s.number, s.created_at);
    if bits & caps::MANAGE == 0 {
        return SnapshotResult::Invalid("it is not signed by an owner device".into());
    }
    // 3. The authority entries of revisions 1..=N, in order.
    let mut expected = Vec::new();
    for n in chain.iter().filter(|n| n.number <= s.number) {
        let rev = &archive.revisions[&n.digest];
        for a in &rev.revision.authority {
            expected.push(Snapshot::authority_entry(n.number, a));
        }
    }
    let got: Vec<Vec<u8>> = s
        .authority
        .iter()
        .map(|(n, a)| Snapshot::authority_entry(*n, a))
        .collect();
    if got != expected {
        return SnapshotResult::Invalid(
            "its authority entries are not those of the history".into(),
        );
    }
    // 4. The catalog key opens the image.
    let mut keys = CatalogKeys::new(keyring, &archive.envelopes);
    let replay_chain = chain
        .iter()
        .filter(|n| n.number <= s.number)
        .map(|n| (&archive.revisions[&n.digest], n.signer_caps));
    let (catalog, stop): (Catalog, _) = Catalog::replay(replay_chain, &mut keys);
    if let Some(stop) = stop {
        return SnapshotResult::CannotOpen(format!(
            "the history does not replay to revision {}: {}",
            s.number, stop.error.message
        ));
    }
    let Some(key) = keys.get(s.scope_id, s.access_epoch) else {
        return SnapshotResult::CannotOpen(format!(
            "no key opens the catalog of access epoch {}",
            s.access_epoch
        ));
    };
    let image = match crypto::open(&s.image, &[key], crate::encoding::MAX_RECORD_BYTES) {
        Ok(i) => i,
        Err(e) => return SnapshotResult::CannotOpen(format!("the image: {}", e.message)),
    };
    // 5. The image equals the replay, byte for byte.
    let (mine, digests) = catalog.image();
    if image.as_slice() != mine.as_slice() {
        return SnapshotResult::Differs("the namespace image differs".into());
    }
    if s.manifest_digests != digests {
        return SnapshotResult::Differs("the manifest list differs".into());
    }
    SnapshotResult::Matches
}
