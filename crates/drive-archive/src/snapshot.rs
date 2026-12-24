//! Verification of snapshots against the replay of history (format section
//! 17): a reader reports whether each one matches. A history with a lost
//! revision can start from a snapshot that the owner names (section 17.1).

use crate::archive::Archive;
use crate::catalog::{Catalog, CatalogKeys, KeyRing};
use crate::crypto::{self, Identity};
use crate::history::{AuthorityState, History, TreeNode};
use crate::model::{caps, AuthorityChange, OpenedSnapshot, Snapshot};
use crate::{Digest, Id};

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
    if history.base > 0 {
        return SnapshotResult::NotApplicable("the history itself starts at a snapshot".into());
    }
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
        .map(|n| (&*archive.revisions[&n.digest], n.signer_caps));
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

/// A verified snapshot as the start of a history.
pub struct Start {
    /// The revision that the snapshot describes.
    pub node: TreeNode,
    pub catalog: Catalog,
    pub scope: Id,
    pub epoch: u64,
    pub key: Identity,
}

/// The numbers of the snapshots above the verified head, without repeats.
pub fn above_head(archive: &Archive, history: &History) -> Vec<u64> {
    let mut out: Vec<u64> = archive
        .snapshots
        .iter()
        .map(|s| s.snapshot.number)
        .filter(|n| *n > history.head_number())
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Checks a snapshot above the verified head as the start of a history
/// (format section 17.1). The error says why it cannot be one.
pub fn start(
    archive: &Archive,
    history: &History,
    keyring: &KeyRing,
    opened: &OpenedSnapshot,
) -> Result<Start, String> {
    let s = &opened.snapshot;
    let vault = archive.bootstrap.vault_id;
    let head = history.head_number();
    // 1. Its revision.
    if s.vault_id != vault || s.number <= head {
        return Err("it is not of a revision after the verified history".into());
    }
    let mut known = archive
        .revisions
        .values()
        .filter(|r| r.revision.number == s.number && r.revision.vault_id == vault)
        .peekable();
    if known.peek().is_some() && !known.any(|r| r.digest == s.revision_digest) {
        return Err(format!("revision {} has another digest", s.number));
    }
    // 2. The authority from the trust anchor on.
    let mut state = AuthorityState::initial(&archive.bootstrap);
    match s.authority.first() {
        Some((1, first)) => match &first.change {
            AuthorityChange::Grant(g) if g.scope_id == s.scope_id => {
                state.vault_scope = Some(g.scope_id)
            }
            _ => return Err("its first authority entry is no grant for its scope".into()),
        },
        _ => return Err("it has no authority entry of revision 1".into()),
    }
    let mut last = 1;
    for (number, entry) in &s.authority {
        if *number < last || *number > s.number {
            return Err("its authority entries are out of order".into());
        }
        last = *number;
        state
            .apply_entries(vault, *number, std::slice::from_ref(entry))
            .map_err(|e| format!("its authority entries do not verify: {e}"))?;
    }
    let verified: Vec<Vec<u8>> = history
        .chain
        .iter()
        .map(|&i| &history.nodes[i])
        .flat_map(|n| {
            let entries = &archive.revisions[&n.digest].revision.authority;
            entries
                .iter()
                .map(|a| Snapshot::authority_entry(n.number, a))
        })
        .collect();
    let same: Vec<Vec<u8>> = s
        .authority
        .iter()
        .filter(|(n, _)| *n <= head)
        .map(|(n, a)| Snapshot::authority_entry(*n, a))
        .collect();
    if verified != same {
        return Err("its authority entries are not those of the verified history".into());
    }
    // The next revision keeps this epoch or starts the one after it.
    state.access_epoch = Some(s.access_epoch);
    // 3. The signer.
    let bits = state.capabilities(s.signer_device, &opened.signer_key, s.number, s.created_at);
    if bits & caps::MANAGE == 0 {
        return Err("it is not signed by an owner device".into());
    }
    // 4. The key.
    let of_revisions = archive.revisions.values().flat_map(|r| {
        let keys = r.revision.catalog_keys.iter();
        keys.filter(|k| k.scope_id == s.scope_id && k.access_epoch == s.access_epoch)
            .map(|k| &k.envelope)
    });
    let of_records = archive.envelopes.iter().map(|e| &e.envelope);
    let (key, image) = s
        .key_envelope
        .iter()
        .chain(of_revisions)
        .chain(of_records)
        .filter_map(|env| keyring.open(env, s.scope_id))
        .find_map(|key| {
            let image = crypto::open(&s.image, &[&key], crate::encoding::MAX_RECORD_BYTES);
            image.ok().map(|image| (key, image))
        })
        .ok_or("no key of the kit opens its image")?;
    // 5. The image.
    let catalog = Catalog::from_image(&image, s.number).map_err(|e| e.message)?;
    if catalog.image().1 != s.manifest_digests {
        return Err("its manifest list is not that of its image".into());
    }
    Ok(Start {
        node: TreeNode {
            digest: s.revision_digest,
            number: s.number,
            parent: None,
            children: Vec::new(),
            state: std::sync::Arc::new(state),
            signer_caps: 0,
        },
        catalog,
        scope: s.scope_id,
        epoch: s.access_epoch,
        key,
    })
}
