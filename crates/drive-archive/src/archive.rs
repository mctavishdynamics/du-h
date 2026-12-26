//! Loading a vault from one or more storage roots, and reading verified
//! version content from them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::catalog::{Catalog, CatalogKeys, KeyRing, ReplayStop, VersionEntry};
use crate::crypto::{self, Identity};
use crate::encoding::MAX_RECORD_BYTES;
use crate::error::{ArchiveError, ErrorKind, Result};
use crate::history::{self, BranchSelector, History};
use crate::layout;
use crate::model::{
    self, caps, Bootstrap, KeyEnvelopeRecord, ManifestSecret, OpenedCheckpoint, OpenedManifest,
    OpenedRevision, RecipientKind, SegmentRef,
};
use crate::record::{self, RecordType, MAX_SIGNATURES, SIGNATURE_BYTES};
use crate::source::{self, Mark, Source};
use crate::{Digest, Id};

const RECORD_LIMIT: usize = MAX_RECORD_BYTES + 32 + MAX_SIGNATURES * SIGNATURE_BYTES;
const BOOTSTRAP_LIMIT: usize = 1 << 20;

/// A problem with one stored copy.
#[derive(Clone, Debug)]
pub struct Problem {
    pub kind: ErrorKind,
    pub source: String,
    pub key: String,
    pub message: String,
    /// True when a record that recovery needs is damaged here and no source
    /// holds a good copy under the same key.
    pub lost: bool,
}

/// What one source holds.
#[derive(Clone, Debug, Default)]
pub struct SourceReport {
    pub name: String,
    pub bootstrap: Option<Digest>,
    pub records: usize,
    /// Revision numbers whose records this source holds.
    pub revisions: BTreeMap<u64, Vec<Digest>>,
    pub access_error: Option<String>,
}

/// Everything found for one vault across its sources. The records are
/// shared, so that a copy of it costs little.
#[derive(Clone)]
pub struct Archive {
    pub sources: Vec<Arc<dyn Source>>,
    /// How far the only source was read, when it can tell.
    mark: Option<Mark>,
    pub bootstrap: Bootstrap,
    pub bootstrap_digest: Digest,
    /// The exact bytes of the bootstrap record.
    pub bootstrap_record: Vec<u8>,
    /// Why the copy in the kit stood in for the bootstrap object.
    pub bootstrap_lost: Option<ArchiveError>,
    pub revisions: history::Revisions,
    pub manifests: HashMap<Digest, Arc<OpenedManifest>>,
    /// The versions that any decodable manifest record names, also one whose
    /// signature or digest is wrong.
    named_versions: HashSet<Id>,
    pub envelopes: Vec<KeyEnvelopeRecord>,
    /// The key that signed each record of `envelopes`, in the same order.
    pub envelope_signers: Vec<[u8; 32]>,
    pub checkpoints: Vec<OpenedCheckpoint>,
    pub snapshots: Vec<model::OpenedSnapshot>,
    /// The revisions of the snapshot records that are there but damaged.
    pub damaged_snapshots: Vec<u64>,
    /// Records of kinds that recovery does not need: snapshots, inventories
    /// and sidecars.
    pub ignored: BTreeMap<&'static str, usize>,
    pub problems: Vec<Problem>,
    pub reports: Vec<SourceReport>,
    /// The highest number in any revision record of this vault that decodes,
    /// also when its signature does not verify.
    pub highest_revision: u64,
}

/// New records that changed nothing but the end of the history.
struct News {
    revisions: Vec<Arc<OpenedRevision>>,
    manifests: Vec<Arc<OpenedManifest>>,
    mark: Mark,
}

/// The keys directly in the records area, as [`Source::list`] gives them.
fn records_only(mut keys: Vec<String>, prefix: &str) -> Vec<String> {
    let dir = format!("{}/", prefix.trim_end_matches('/'));
    keys.retain(|k| {
        k.strip_prefix(&dir)
            .is_some_and(|rest| !rest.contains('/') && !rest.starts_with('.'))
    });
    keys
}

/// Opens a bootstrap record and checks it against the kit and against what
/// this code reads.
fn open_bootstrap(
    bytes: &[u8],
    vault_id: Id,
    trust_anchor: &[u8; 32],
) -> Result<(Bootstrap, Digest)> {
    let (boot, digest) = Bootstrap::open(bytes).map_err(|e| record::refusal(bytes, e))?;
    if &boot.trust_anchor != trust_anchor {
        return Err(ArchiveError::wrong_key(
            "the trust anchor of the bootstrap is not the trust anchor of the kit",
        ));
    }
    if boot.vault_id != vault_id {
        return Err(ArchiveError::wrong_key("the bootstrap names another vault"));
    }
    if boot.archive_format != u64::from(crate::FORMAT_VERSION) {
        return Err(ArchiveError::unsupported(format!(
            "the bootstrap names archive format version {}; this reader reads version {}",
            boot.archive_format,
            crate::FORMAT_VERSION
        )));
    }
    if boot.name_key_version != crate::names::NAME_KEY_VERSION {
        return Err(ArchiveError::unsupported(format!(
            "the bootstrap names name key version {:?}; this reader knows {:?}",
            boot.name_key_version,
            crate::names::NAME_KEY_VERSION
        )));
    }
    Ok((boot, digest))
}

/// Why no vault could be loaded.
#[derive(Debug)]
pub struct LoadFailure {
    pub error: ArchiveError,
    pub problems: Vec<Problem>,
    pub reports: Vec<SourceReport>,
}

impl Archive {
    /// Finds the bootstrap of `vault_id`, checks it against the trust anchor
    /// of the kit, and reads every record of the vault from every source.
    pub fn load(
        sources: Vec<Box<dyn Source>>,
        vault_id: Id,
        trust_anchor: &[u8; 32],
    ) -> std::result::Result<Self, LoadFailure> {
        Self::load_inner(sources, vault_id, trust_anchor, None, None)
    }

    /// Loads as [`Archive::load`] does, with the kit's own copy of the
    /// bootstrap for a vault whose bootstrap object is lost.
    pub fn load_with_kit(
        sources: Vec<Box<dyn Source>>,
        kit: &crate::kit::Kit,
    ) -> std::result::Result<Self, LoadFailure> {
        Self::load_inner(
            sources,
            kit.vault_id,
            &kit.trust_anchor,
            kit.bootstrap.as_deref(),
            None,
        )
    }

    /// Loads as [`Archive::load`] does, and takes over the records that
    /// `known` verified before: the digest covers the exact bytes, so the
    /// same bytes are not verified twice. A source that can tell what it got
    /// since `known` read it is asked for nothing else.
    pub fn load_after(
        sources: Vec<Box<dyn Source>>,
        vault_id: Id,
        trust_anchor: &[u8; 32],
        known: Option<&Archive>,
    ) -> std::result::Result<Self, LoadFailure> {
        if let (Some(k), [source]) = (known, &sources[..]) {
            let same =
                k.bootstrap.vault_id == vault_id && k.bootstrap.trust_anchor == *trust_anchor;
            let added = k.mark.filter(|_| same).and_then(|m| source.added(Some(m)));
            if let Some((keys, mark)) = added {
                let mut archive = k.clone();
                archive.sources = sources.into_iter().map(Arc::from).collect();
                archive.mark = Some(mark);
                archive.read_records(None, Some(keys));
                return Ok(archive);
            }
        }
        Self::load_inner(sources, vault_id, trust_anchor, None, known)
    }

    /// What `source` got since this archive was read from it, when it is
    /// nothing but good revisions and manifests of this vault.
    fn news(&self, source: &dyn Source) -> Option<News> {
        let (keys, mark) = source.added(Some(self.mark?))?;
        let mut news = News {
            revisions: Vec::new(),
            manifests: Vec::new(),
            mark,
        };
        let vault = self.bootstrap.vault_id;
        for key in records_only(keys, &layout::records_prefix(&vault)) {
            let bytes = source.get(&key, RECORD_LIMIT).ok()??;
            match RecordType::from_u8(record::peek(&bytes).ok()?.1)? {
                RecordType::Revision => {
                    let r = model::Revision::open(&bytes).ok()?;
                    if r.revision.vault_id != vault || self.revisions.contains_key(&r.digest) {
                        return None;
                    }
                    news.revisions.push(Arc::new(r));
                }
                RecordType::Manifest => {
                    let m = model::Manifest::open(&bytes).ok()?;
                    if m.manifest.vault_id != vault || self.manifests.contains_key(&m.digest) {
                        return None;
                    }
                    news.manifests.push(Arc::new(m));
                }
                _ => return None,
            }
        }
        news.revisions.sort_by_key(|r| r.revision.number);
        Some(news)
    }

    /// Adds what [`Archive::news`] found, after the history took it over.
    fn take(&mut self, news: News) {
        self.mark = Some(news.mark);
        let report = &mut self.reports[0];
        report.records += news.revisions.len() + news.manifests.len();
        for r in news.revisions {
            let number = r.revision.number;
            self.highest_revision = self.highest_revision.max(number);
            report.revisions.entry(number).or_default().push(r.digest);
            self.revisions.insert(r.digest, r);
        }
        for m in news.manifests {
            self.named_versions.insert(m.manifest.version_id);
            self.manifests.insert(m.digest, m);
        }
    }

    /// The archive of records that this device verified before and kept
    /// where nobody else can change them. No signature is checked again; what
    /// the history says is. It has no source until [`Archive::attach`].
    pub fn reopen<'r>(
        records: impl IntoIterator<Item = &'r [u8]>,
        vault_id: Id,
        trust_anchor: &[u8; 32],
    ) -> Result<Self> {
        let mut bootstrap = None;
        let mut report = SourceReport::default();
        let mut revisions = history::Revisions::new();
        let mut manifests = HashMap::new();
        for bytes in records {
            report.records += 1;
            match RecordType::from_u8(record::peek(bytes)?.1) {
                Some(RecordType::Bootstrap) => {
                    bootstrap = Some((open_bootstrap(bytes, vault_id, trust_anchor)?, bytes));
                }
                Some(RecordType::Revision) => {
                    let r = model::Revision::reopen(bytes)?;
                    let of_number = report.revisions.entry(r.revision.number).or_default();
                    of_number.push(r.digest);
                    revisions.insert(r.digest, Arc::new(r));
                }
                Some(RecordType::Manifest) => {
                    let m = model::Manifest::reopen(bytes)?;
                    manifests.insert(m.digest, Arc::new(m));
                }
                _ => return Err(ArchiveError::malformed("a kept record of another kind")),
            }
        }
        let ((bootstrap, bootstrap_digest), bytes) =
            bootstrap.ok_or_else(|| ArchiveError::missing("no kept bootstrap"))?;
        // The bootstrap is not in the records area.
        report.records -= 1;
        report.bootstrap = Some(bootstrap_digest);
        Ok(Archive {
            sources: Vec::new(),
            mark: None,
            bootstrap,
            bootstrap_digest,
            bootstrap_record: bytes.to_vec(),
            bootstrap_lost: None,
            named_versions: manifests
                .values()
                .map(|m: &Arc<OpenedManifest>| m.manifest.version_id)
                .collect(),
            highest_revision: report.revisions.keys().next_back().copied().unwrap_or(0),
            revisions,
            manifests,
            envelopes: Vec::new(),
            envelope_signers: Vec::new(),
            checkpoints: Vec::new(),
            snapshots: Vec::new(),
            damaged_snapshots: Vec::new(),
            ignored: BTreeMap::new(),
            problems: Vec::new(),
            reports: vec![report],
        })
    }

    /// Goes on with a source that holds exactly the records of this archive
    /// up to `mark`.
    pub fn attach(&mut self, source: Box<dyn Source>, mark: Mark) {
        self.reports[0].name = source.name().into();
        self.sources = vec![Arc::from(source)];
        self.mark = Some(mark);
    }

    /// How far the source was read, when every record until there is a good
    /// revision or manifest of this vault, or its bootstrap.
    pub fn plain_until(&self) -> Option<Mark> {
        let known = 1 + self.revisions.len() + self.manifests.len();
        self.mark
            .filter(|m| m.count == known && self.problems.is_empty())
    }

    fn load_inner(
        sources: Vec<Box<dyn Source>>,
        vault_id: Id,
        trust_anchor: &[u8; 32],
        kit_bootstrap: Option<&[u8]>,
        known: Option<&Archive>,
    ) -> std::result::Result<Self, LoadFailure> {
        let mut problems = Vec::new();
        let mut reports: Vec<SourceReport> = sources
            .iter()
            .map(|s| SourceReport {
                name: s.name().to_string(),
                ..Default::default()
            })
            .collect();
        let key = layout::bootstrap_key(&vault_id);
        // The copies that verify with the kit, each with its bytes.
        let mut found: Vec<(Vec<u8>, Bootstrap, Digest)> = Vec::new();
        let mut other_vaults = false;
        for (i, source) in sources.iter().enumerate() {
            let e = match source.get(&key, BOOTSTRAP_LIMIT) {
                Ok(Some(bytes)) => match open_bootstrap(&bytes, vault_id, trust_anchor) {
                    Ok((boot, digest)) => {
                        reports[i].bootstrap = Some(digest);
                        found.push((bytes, boot, digest));
                        continue;
                    }
                    Err(e) => e,
                },
                Ok(None) => {
                    if let Ok(list) = source.list(layout::BOOTSTRAP_PREFIX) {
                        other_vaults |= !list.is_empty();
                    }
                    continue;
                }
                Err(e) => {
                    reports[i].access_error = Some(e.message.clone());
                    e
                }
            };
            problems.push(Problem {
                kind: e.kind,
                source: source.name().into(),
                key: key.clone(),
                message: e.message,
                lost: false,
            });
        }
        let fail =
            |error: ArchiveError, problems: Vec<Problem>, reports: Vec<SourceReport>| LoadFailure {
                error,
                problems,
                reports,
            };
        let mut bootstrap_lost = None;
        if found.is_empty() {
            // The kit holds a copy. It stands in only for a vault whose
            // records are here, so that a wrong source is still named.
            let copy = kit_bootstrap.filter(|_| {
                let records = layout::records_prefix(&vault_id);
                sources
                    .iter()
                    .any(|s| s.list(&records).is_ok_and(|l| !l.is_empty()))
            });
            if let Some(bytes) = copy {
                if let Ok((boot, digest)) = open_bootstrap(bytes, vault_id, trust_anchor) {
                    bootstrap_lost = Some(match problems.first() {
                        None => ArchiveError::missing(
                            "the bootstrap object is in no source; the copy in the kit is used and everything else goes on",
                        ),
                        Some(p) => ArchiveError::new(
                            p.kind,
                            format!(
                                "no source holds a good bootstrap object ({}); the copy in the kit is used and everything else goes on",
                                p.message
                            ),
                        ),
                    });
                    found.push((bytes.to_vec(), boot, digest));
                }
            }
        }
        if found.is_empty() {
            let of = |kind: ErrorKind| problems.iter().find(|p| p.kind == kind);
            let error = if !reports.is_empty() && reports.iter().all(|r| r.access_error.is_some()) {
                ArchiveError::access("no source can be read")
            } else if let Some(p) = of(ErrorKind::Unsupported)
                .or_else(|| of(ErrorKind::WrongKey))
                .or_else(|| of(ErrorKind::Access))
            {
                ArchiveError::new(p.kind, p.message.clone())
            } else if !problems.is_empty() {
                ArchiveError::auth(format!(
                    "the bootstrap of vault {} does not verify in any source",
                    vault_id
                ))
            } else if other_vaults {
                ArchiveError::wrong_key(format!(
                    "the sources hold other vaults, but not vault {vault_id} of this kit"
                ))
            } else {
                ArchiveError::missing(format!("no source holds a bootstrap of vault {vault_id}"))
            };
            return Err(fail(error, problems, reports));
        }
        // Only copies that verify can disagree.
        let (bootstrap_record, bootstrap, bootstrap_digest) = found[0].clone();
        if found.iter().any(|(_, _, d)| *d != bootstrap_digest) {
            return Err(fail(
                ArchiveError::new(ErrorKind::Invalid, "the sources hold different bootstrap records for this vault; the roots disagree"),
                problems,
                reports,
            ));
        }

        let mut archive = Archive {
            sources: sources.into_iter().map(Arc::from).collect(),
            mark: None,
            bootstrap,
            bootstrap_digest,
            bootstrap_record,
            bootstrap_lost,
            revisions: HashMap::new(),
            manifests: HashMap::new(),
            named_versions: HashSet::new(),
            envelopes: Vec::new(),
            envelope_signers: Vec::new(),
            checkpoints: Vec::new(),
            snapshots: Vec::new(),
            damaged_snapshots: Vec::new(),
            ignored: BTreeMap::new(),
            problems,
            reports,
            highest_revision: 0,
        };
        let known = known.filter(|k| k.bootstrap_digest == bootstrap_digest);
        archive.read_records(known, None);
        Ok(archive)
    }

    /// Reads every record, or only those of `only` from the one source.
    fn read_records(&mut self, known: Option<&Archive>, mut only: Option<Vec<String>>) {
        // Taken out, so that the records can go into `self` while it reads.
        let sources = std::mem::take(&mut self.sources);
        let prefix = layout::records_prefix(&self.bootstrap.vault_id);
        // Whether each distinct record is good.
        let mut seen: HashMap<Digest, bool> = HashMap::new();
        // Keys with a good record. One source has no second copy to look for.
        let several = sources.len() > 1;
        let mut good: HashSet<String> = HashSet::new();
        for i in 0..sources.len() {
            let added = match only.take() {
                Some(keys) => Some(keys),
                None if several => None,
                None => sources[i].added(None).map(|(mut keys, mark)| {
                    self.mark = Some(mark);
                    keys.sort_unstable();
                    keys
                }),
            };
            let keys = match added {
                Some(keys) => records_only(keys, &prefix),
                None => match sources[i].list(&prefix) {
                    Ok(keys) => keys,
                    Err(e) => {
                        self.reports[i].access_error = Some(e.message.clone());
                        self.problem(sources[i].name(), &prefix, e);
                        continue;
                    }
                },
            };
            // In parts, so that few records are in memory at a time.
            let read = keys.chunks(64).flat_map(|part| {
                let got = source::get_all(&*sources[i], part, RECORD_LIMIT);
                part.iter().cloned().zip(got)
            });
            for (key, got) in read {
                let bytes = match got {
                    Ok(Some(bytes)) => bytes,
                    Ok(None) => continue,
                    Err(e) => {
                        // The next read has to ask for it again.
                        self.mark = None;
                        self.problem(sources[i].name(), &key, e);
                        continue;
                    }
                };
                self.reports[i].records += 1;
                let digest = Digest::of(&bytes);
                if let Some(k) = known {
                    if several
                        && (k.revisions.contains_key(&digest) || k.manifests.contains_key(&digest))
                    {
                        good.insert(key.clone());
                    }
                    if let Some(rev) = k.revisions.get(&digest) {
                        self.highest_revision = self.highest_revision.max(rev.revision.number);
                        self.reports[i]
                            .revisions
                            .entry(rev.revision.number)
                            .or_default()
                            .push(digest);
                        self.revisions.entry(digest).or_insert_with(|| rev.clone());
                        continue;
                    }
                    if let Some(m) = k.manifests.get(&digest) {
                        self.named_versions.insert(m.manifest.version_id);
                        self.manifests.entry(digest).or_insert_with(|| m.clone());
                        continue;
                    }
                }
                if let Ok((_, t)) = record::peek(&bytes) {
                    if t == RecordType::Revision as u8 {
                        if let Ok(frame) = record::parse(&bytes) {
                            if let Ok(rev) = model::Revision::decode(frame.body) {
                                if rev.vault_id == self.bootstrap.vault_id {
                                    self.highest_revision = self.highest_revision.max(rev.number);
                                }
                                self.reports[i]
                                    .revisions
                                    .entry(rev.number)
                                    .or_default()
                                    .push(digest);
                            }
                        }
                    }
                }
                let ok = match seen.get(&digest) {
                    Some(ok) => *ok,
                    None => {
                        let ok = match self.classify(&bytes) {
                            Ok(()) => true,
                            Err(e) => {
                                let e = record::refusal(&bytes, e);
                                // A snapshot, inventory, sidecar or
                                // checkpoint changes no restore.
                                let optional = record::peek(&bytes).is_ok_and(|(_, t)| {
                                    matches!(
                                        RecordType::from_u8(t),
                                        Some(
                                            RecordType::Snapshot
                                                | RecordType::Inventory
                                                | RecordType::Sidecar
                                                | RecordType::Checkpoint
                                        )
                                    )
                                });
                                self.problem(sources[i].name(), &key, e);
                                if optional {
                                    self.problems.last_mut().expect("added").lost = false;
                                }
                                false
                            }
                        };
                        seen.insert(digest, ok);
                        ok
                    }
                };
                if ok && several {
                    good.insert(key);
                }
            }
        }
        self.sources = sources;
        for p in self.problems.iter_mut().filter(|p| p.lost) {
            p.lost = !good.contains(&p.key);
        }
    }

    fn problem(&mut self, source: &str, key: &str, e: ArchiveError) {
        self.problems.push(Problem {
            kind: e.kind,
            source: source.into(),
            key: key.into(),
            message: e.message,
            // Until the last source is read; see `read_records`.
            lost: matches!(e.kind, ErrorKind::Malformed | ErrorKind::Authentication),
        });
    }

    fn classify(&mut self, bytes: &[u8]) -> Result<()> {
        let frame = record::parse(bytes)?;
        let vault = self.bootstrap.vault_id;
        match frame.record_type {
            RecordType::Revision => {
                let rev = model::Revision::open(bytes)?;
                if rev.revision.vault_id != vault {
                    return Err(ArchiveError::invalid("revision names another vault"));
                }
                self.revisions.insert(rev.digest, Arc::new(rev));
            }
            RecordType::Manifest => {
                let body = crate::encoding::decode(frame.body, "manifest");
                if let Ok(id) = body.and_then(|b| b.id(2)) {
                    self.named_versions.insert(id);
                }
                let m = model::Manifest::open(bytes)?;
                if m.manifest.vault_id != vault {
                    return Err(ArchiveError::invalid("manifest names another vault"));
                }
                self.manifests.insert(m.digest, Arc::new(m));
            }
            RecordType::Envelope => {
                let (env, key) = KeyEnvelopeRecord::open(bytes)?;
                if env.vault_id != vault {
                    return Err(ArchiveError::invalid("envelope names another vault"));
                }
                self.envelopes.push(env);
                self.envelope_signers.push(key);
            }
            RecordType::Checkpoint => {
                let c = model::Checkpoint::open(bytes)?;
                if c.checkpoint.vault_id == vault {
                    self.checkpoints.push(c);
                }
            }
            RecordType::Bootstrap => {
                return Err(ArchiveError::malformed(
                    "a bootstrap record in the records area",
                ))
            }
            RecordType::Segment => {
                return Err(ArchiveError::malformed(
                    "a data segment in the records area",
                ))
            }
            RecordType::Snapshot => {
                let snap = model::Snapshot::open(bytes).inspect_err(|_| {
                    let body = crate::encoding::decode(frame.body, "snapshot").ok();
                    let of = body.filter(|b| b.id(1).is_ok_and(|id| id == vault));
                    self.damaged_snapshots
                        .extend(of.and_then(|b| b.u64(2).ok()));
                })?;
                if snap.snapshot.vault_id == vault
                    && !self.snapshots.iter().any(|x| x.digest == snap.digest)
                {
                    self.snapshots.push(snap);
                }
            }
            other @ (RecordType::Inventory | RecordType::Sidecar) => {
                *self.ignored.entry(other.name()).or_default() += 1;
            }
        }
        Ok(())
    }

    /// Verifies the history.
    pub fn history(&self, selector: &BranchSelector) -> History {
        let mut h = history::verify(
            &self.bootstrap,
            self.bootstrap_digest,
            &self.revisions,
            selector,
        );
        h.highest_found = h.highest_found.max(self.highest_revision);
        h
    }

    /// Replays the catalog along the selected chain, up to `upto` when
    /// given.
    pub fn catalog(
        &self,
        history: &History,
        keyring: &KeyRing,
        upto: Option<u64>,
    ) -> (Catalog, Option<ReplayStop>) {
        let mut keys = CatalogKeys::new(keyring, &self.envelopes);
        let chain = history
            .chain
            .iter()
            .map(|&i| &history.nodes[i])
            .filter(|n| upto.is_none_or(|u| n.number <= u))
            .map(|n| (&*self.revisions[&n.digest], n.signer_caps));
        Catalog::replay(chain, &mut keys)
    }

    /// Verifies the history that starts at a snapshot.
    pub fn history_from(
        &self,
        start: &crate::snapshot::Start,
        selector: &BranchSelector,
    ) -> History {
        let mut h = history::verify_from(
            &self.bootstrap,
            start.node.clone(),
            &self.revisions,
            selector,
        );
        h.highest_found = h.highest_found.max(self.highest_revision);
        h
    }

    /// Replays the revisions after the snapshot that the history starts from.
    pub fn catalog_from(
        &self,
        start: &crate::snapshot::Start,
        history: &History,
        keyring: &KeyRing,
        upto: Option<u64>,
    ) -> (Catalog, Option<ReplayStop>) {
        let mut keys = CatalogKeys::new(keyring, &self.envelopes);
        keys.insert(start.scope, start.epoch, start.key.clone_identity());
        let later = history
            .chain
            .iter()
            .map(|&i| &history.nodes[i])
            .filter(|n| n.number > history.base && upto.is_none_or(|u| n.number <= u))
            .map(|n| (&*self.revisions[&n.digest], n.signer_caps));
        start.catalog.clone().replay_on(later, &mut keys)
    }

    /// Replays the whole selected chain, on the catalog of a session that
    /// already replayed it up to the revision with `digest`. The result is
    /// the one of [`Archive::catalog`]; a chain that does not pass that
    /// revision is replayed from the start.
    pub fn catalog_after(
        &self,
        history: &History,
        keyring: &KeyRing,
        known: &Catalog,
        digest: &Digest,
    ) -> (Catalog, Option<ReplayStop>) {
        let nodes = history.chain.iter().map(|&i| &history.nodes[i]);
        let Some(at) = nodes
            .clone()
            .position(|n| n.digest == *digest && n.number == known.revision)
        else {
            return self.catalog(history, keyring, None);
        };
        let mut keys = CatalogKeys::new(keyring, &self.envelopes);
        for n in nodes.clone().take(at + 1) {
            keys.learn(&self.revisions[&n.digest]);
        }
        let rest = nodes
            .skip(at + 1)
            .map(|n| (&*self.revisions[&n.digest], n.signer_caps));
        known.clone().replay_on(rest, &mut keys)
    }

    /// The manifest of a version of the catalog, as [`Self::manifest`] gives
    /// it, which must also name that version.
    pub fn version_manifest(
        &self,
        version: &VersionEntry,
        history: &History,
    ) -> Result<&OpenedManifest> {
        if !self.manifests.contains_key(&version.manifest_digest)
            && self.named_versions.contains(&version.version_id)
        {
            // It is there, so nobody should search for a lost object.
            return Err(ArchiveError::malformed(format!(
                "the manifest of version {} is damaged: no copy has the digest that the revision names",
                version.version_id
            )));
        }
        let m = self.manifest(&version.manifest_digest, history, version.revision)?;
        if m.manifest.version_id != version.version_id {
            return Err(ArchiveError::auth(format!(
                "manifest {} names version {} and not version {}",
                version.manifest_digest.short(),
                m.manifest.version_id,
                version.version_id
            )));
        }
        Ok(m)
    }

    /// Opens the manifest of a version and checks its signer: the device
    /// must have held a contribute grant at the revision that committed it.
    pub fn manifest(
        &self,
        digest: &Digest,
        history: &History,
        committed_at: u64,
    ) -> Result<&OpenedManifest> {
        let m = self.manifests.get(digest).ok_or_else(|| {
            ArchiveError::missing(format!("manifest {} is in no source", digest.short()))
        })?;
        // A manifest that breaks a rule is damaged for a reader, not a
        // question of the history.
        // The authority at the snapshot that a history starts from also tells
        // that of every revision before it.
        let node = if committed_at <= history.base {
            history.nodes.first()
        } else {
            history.at(committed_at)
        }
        .ok_or_else(|| {
            ArchiveError::auth(format!(
                "revision {committed_at} is not in the verified history"
            ))
        })?;
        // The expiry time of a grant is checked against the revision that
        // commits the version.
        let time = self
            .revisions
            .get(&node.digest)
            .filter(|_| committed_at > history.base)
            .map_or(0, |r| r.revision.created_at);
        let bits =
            node.state
                .capabilities(m.manifest.signer_device, &m.signer_key, committed_at, time);
        if bits & caps::CONTRIBUTE == 0 {
            return Err(ArchiveError::auth(format!(
                "manifest {} is signed by device {} without a contribute grant at revision {committed_at}",
                digest.short(),
                m.manifest.signer_device
            )));
        }
        if m.manifest.vault_id != self.bootstrap.vault_id {
            return Err(ArchiveError::auth("manifest names another vault"));
        }
        if node.state.vault_scope != Some(m.manifest.scope_id) {
            return Err(ArchiveError::auth(format!(
                "manifest {} is not in the scope of the vault",
                digest.short()
            )));
        }
        Ok(m)
    }

    /// Unwraps the version key of a manifest.
    pub fn version_key(&self, m: &OpenedManifest, keyring: &KeyRing) -> Result<Identity> {
        let scope = m.manifest.scope_id;
        for env in &m.manifest.key_envelopes {
            if let Some(id) = keyring.open(env, scope) {
                return Ok(id);
            }
        }
        for env in self.envelopes.iter().filter(|e| e.owner_digest == m.digest) {
            // A record that anybody put there can hold a wrong key.
            if let Some(id) = keyring.open(&env.envelope, scope) {
                if crypto::open(&m.manifest.secret, &[&id], MAX_RECORD_BYTES).is_ok() {
                    return Ok(id);
                }
            }
        }
        let epochs: Vec<u64> = m
            .manifest
            .key_envelopes
            .iter()
            .filter(|e| e.recipient_kind == RecipientKind::Recovery)
            .map(|e| e.recipient_epoch)
            .collect();
        Err(ArchiveError::wrong_key(format!(
            "no key opens version {}; it is wrapped for recovery epochs {epochs:?}",
            m.manifest.version_id
        )))
    }

    /// Fetches one segment object from the first source whose copy matches
    /// the manifest. Damaged copies are returned for the report.
    pub fn fetch_segment(&self, segment: &SegmentRef) -> SegmentFetch {
        let key = layout::object_key(&self.bootstrap.vault_id, &segment.object_id);
        let mut damaged = Vec::new();
        let mut unreadable = Vec::new();
        let mut missing = 0;
        // Read up to the format limit, so that a copy of another length is
        // reported as a length mismatch.
        let limit = crypto::MAX_SEGMENT_CIPHERTEXT + record::HEADER_BYTES + 1;
        for source in &self.sources {
            match source.get(&key, limit) {
                Ok(Some(bytes)) => match model::segment_ciphertext(&bytes, segment) {
                    Ok(_) => {
                        return SegmentFetch {
                            bytes: Some(bytes),
                            damaged,
                            unreadable,
                            missing,
                        }
                    }
                    Err(e) => damaged.push((source.name().to_string(), e.message)),
                },
                Ok(None) => missing += 1,
                Err(e) if e.kind == ErrorKind::Access => {
                    unreadable.push((source.name().to_string(), e.message))
                }
                Err(e) => damaged.push((source.name().to_string(), e.message)),
            }
        }
        SegmentFetch {
            bytes: None,
            damaged,
            unreadable,
            missing,
        }
    }

    /// Decrypts one fetched segment and checks it against the secret part
    /// of the manifest.
    pub fn open_segment(
        bytes: &[u8],
        segment: &SegmentRef,
        secret: &model::SegmentSecret,
        key: &Identity,
    ) -> Result<zeroize::Zeroizing<Vec<u8>>> {
        let ct = model::segment_ciphertext(bytes, segment)?;
        let plain = crypto::open(ct, &[key], crypto::MAX_SEGMENT_PLAINTEXT)?;
        if plain.len() as u64 != secret.plaintext_length {
            return Err(ArchiveError::auth(
                "segment plaintext length does not match the manifest",
            ));
        }
        if Digest::of(&plain) != secret.plaintext_digest {
            return Err(ArchiveError::auth(
                "segment plaintext digest does not match the manifest",
            ));
        }
        Ok(plain)
    }

    /// Reads a range of plaintext of a version. Every window that the range
    /// touches is verified against the window hash index before any byte is
    /// returned.
    pub fn read_range(
        &self,
        m: &OpenedManifest,
        secret: &ManifestSecret,
        key: &Identity,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>> {
        self.read_range_with(m, secret, key, offset, len, &|seg| {
            let bytes = self.fetch_segment(seg).into_bytes(&seg.object_id)?;
            Ok(Arc::new(bytes))
        })
    }

    /// As [`Self::read_range`], with the segment objects from `fetch`, which
    /// may keep some. They are checked here again on each use.
    pub fn read_range_with(
        &self,
        m: &OpenedManifest,
        secret: &ManifestSecret,
        key: &Identity,
        offset: u64,
        len: u64,
        fetch: &dyn Fn(&SegmentRef) -> Result<Arc<Vec<u8>>>,
    ) -> Result<Vec<u8>> {
        Self::read_opened_range(m, secret, key, offset, len, fetch)
    }

    /// As [`Self::read_range_with`], for whoever has one opened manifest and
    /// no archive around it.
    pub fn read_opened_range(
        m: &OpenedManifest,
        secret: &ManifestSecret,
        key: &Identity,
        offset: u64,
        len: u64,
        fetch: &dyn Fn(&SegmentRef) -> Result<Arc<Vec<u8>>>,
    ) -> Result<Vec<u8>> {
        let end = offset
            .checked_add(len)
            .ok_or_else(|| ArchiveError::invalid("range overflows"))?;
        if end > secret.size {
            return Err(ArchiveError::invalid(
                "range ends after the end of the version",
            ));
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let w = secret.window_bytes;
        let first_window = offset / w;
        let last_window = (end - 1) / w;
        let win_start = first_window * w;
        let win_end = ((last_window + 1) * w).min(secret.size);
        // Plaintext of the covering windows, segment by segment.
        let mut plain = Vec::with_capacity((win_end - win_start) as usize);
        let mut seg_start = 0u64;
        for (seg, s) in m.manifest.segments.iter().zip(&secret.segments) {
            let seg_end = seg_start + s.plaintext_length;
            if seg_end > win_start && seg_start < win_end {
                let bytes = fetch(seg)?;
                let ct = model::segment_ciphertext(&bytes, seg)?;
                let from = win_start.max(seg_start) - seg_start;
                let to = win_end.min(seg_end) - seg_start;
                let part = read_age_range(ct, key, from, to - from)?;
                plain.extend_from_slice(&part);
            }
            seg_start = seg_end;
        }
        for (i, window) in plain.chunks(w as usize).enumerate() {
            let index = (first_window as usize + i) * 32;
            let expected = &secret.window_hashes[index..index + 32];
            if Digest::of(window).0 != expected {
                return Err(ArchiveError::auth(format!(
                    "window {} does not match the window hash index",
                    first_window as usize + i
                )));
            }
        }
        let skip = (offset - win_start) as usize;
        Ok(plain[skip..skip + len as usize].to_vec())
    }
}

/// Reads a plaintext range of one age file with the seekable reader of the
/// library, which authenticates each chunk that it reads.
fn read_age_range(ciphertext: &[u8], key: &Identity, offset: u64, len: u64) -> Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let decryptor = age::Decryptor::new(std::io::Cursor::new(ciphertext))
        .map_err(|e| ArchiveError::auth(format!("age header does not parse: {e}")))?;
    let secret = key.secret();
    let identity: age::x25519::Identity = age::secrecy::ExposeSecret::expose_secret(&secret)
        .parse()
        .map_err(|_| ArchiveError::malformed("bad version key"))?;
    let mut reader = decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(|e| ArchiveError::auth(format!("age decryption failed: {e}")))?;
    reader
        .seek(SeekFrom::Start(offset))
        .map_err(|e| ArchiveError::auth(format!("seek failed: {e}")))?;
    let mut out = vec![0u8; len as usize];
    reader
        .read_exact(&mut out)
        .map_err(|e| ArchiveError::auth(format!("range does not authenticate: {e}")))?;
    Ok(out)
}

/// Goes on from a verified vault with what `source` got since: the usual
/// case of revisions that follow the head and only change the catalog, which
/// `key` opens. The result is the one of a whole read. The source comes back,
/// and nothing changed, when only a whole read can judge what came.
pub fn advance(
    archive: &mut Arc<Archive>,
    history: &mut Arc<History>,
    catalog: &mut Arc<Catalog>,
    source: Box<dyn Source>,
    key: (Id, u64, &Identity),
) -> std::result::Result<(), Box<dyn Source>> {
    let Some(news) = archive.news(&*source) else {
        return Err(source);
    };
    let known = archive.revisions.len();
    let Some(caps) = history.following(&archive.bootstrap, &news.revisions, known) else {
        return Err(source);
    };
    let mut bodies = Vec::with_capacity(caps.len());
    for (r, caps) in news.revisions.iter().zip(&caps) {
        if (r.revision.scope_id, r.revision.access_epoch) != (key.0, key.1) {
            return Err(source);
        }
        let body = crypto::open(&r.revision.body, &[key.2], MAX_RECORD_BYTES)
            .and_then(|plain| model::RevisionBody::decode(&plain));
        match body {
            Ok(b) if Catalog::authorized(r, &b, *caps).is_ok() => bodies.push(b),
            _ => return Err(source),
        }
    }
    if !bodies.is_empty() {
        let catalog = Arc::make_mut(catalog);
        for (r, body) in news.revisions.iter().zip(&bodies) {
            catalog.apply_authorized(r.revision.number, body);
        }
        Arc::make_mut(history).append(&news.revisions, caps);
    }
    if archive.mark != Some(news.mark) {
        let archive = Arc::make_mut(archive);
        archive.take(news);
        archive.sources = vec![Arc::from(source)];
    }
    Ok(())
}

/// The result of a segment fetch across sources.
pub struct SegmentFetch {
    pub bytes: Option<Vec<u8>>,
    /// Sources whose copy failed, with the reason.
    pub damaged: Vec<(String, String)>,
    /// Sources that could not be read, with the reason. Their copy may be
    /// good.
    pub unreadable: Vec<(String, String)>,
    /// The count of sources without a copy.
    pub missing: usize,
}

impl SegmentFetch {
    /// The bytes, or why there are none. A source that could not be read
    /// comes first: the object is damaged or missing only when every source
    /// answered.
    pub fn into_bytes(self, object: &Id) -> Result<Vec<u8>> {
        if let Some(bytes) = self.bytes {
            return Ok(bytes);
        }
        Err(if let Some((source, why)) = self.unreadable.first() {
            ArchiveError::access(format!(
                "object {object} could not be read from {source} ({why}); run the same command again"
            ))
        } else if let Some((_, why)) = self.damaged.first() {
            ArchiveError::auth(format!(
                "object {object} fails authentication in every source: {why}"
            ))
        } else {
            ArchiveError::missing(format!("object {object} is in no source"))
        })
    }
}
