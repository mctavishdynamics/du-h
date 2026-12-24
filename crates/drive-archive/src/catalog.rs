//! Catalog replay: the tree of nodes and versions at one revision, built
//! from decrypted revision bodies. Readers validate the tree defensively,
//! because an authorized writer can still write invalid data.

use std::collections::BTreeMap;

use crate::crypto::{self, Identity};
use crate::encoding::Encoder;
use crate::error::{ArchiveError, Result};
use crate::model::{
    caps, KeyEnvelopeRecord, OpKind, OpenedRevision, Operation, RecipientKind, RevisionBody,
    StorageRoot, FLAG_SYSTEM,
};
use crate::names;
use crate::{Digest, Id};

/// The private keys that a reader or a device holds.
#[derive(Default)]
pub struct KeyRing {
    /// Recovery identities by recovery epoch.
    pub recovery: Vec<(u64, Identity)>,
    /// Scope access identities by scope and access epoch.
    pub scope_access: Vec<(Id, u64, Identity)>,
}

impl KeyRing {
    /// Opens an envelope that one of the keys can open.
    pub fn open(&self, envelope: &crate::model::Envelope, scope: Id) -> Option<Identity> {
        match envelope.recipient_kind {
            RecipientKind::Recovery => self
                .recovery
                .iter()
                .filter(|(epoch, _)| *epoch == envelope.recipient_epoch)
                .find_map(|(_, id)| envelope.unwrap(id).ok()),
            RecipientKind::ScopeAccess => self
                .scope_access
                .iter()
                .filter(|(s, epoch, _)| *s == scope && *epoch == envelope.recipient_epoch)
                .find_map(|(_, _, id)| envelope.unwrap(id).ok()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Folder,
    File,
}

/// One version of a file.
#[derive(Clone, Debug)]
pub struct VersionEntry {
    pub version_id: Id,
    pub manifest_digest: Digest,
    /// The revision that committed it.
    pub revision: u64,
    pub purged: bool,
}

#[derive(Clone, Debug)]
pub struct Trashed {
    pub revision: u64,
    pub original_parent: Id,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: Id,
    pub kind: NodeKind,
    pub parent: Id,
    pub name: Vec<u8>,
    pub flags: u64,
    pub mtime_ns: Option<i64>,
    pub versions: Vec<VersionEntry>,
    /// The index of the current version in `versions`.
    pub current: Option<usize>,
    /// The revision at which the current version became current.
    pub current_since: u64,
    pub trashed: Option<Trashed>,
    pub purged: bool,
    pub created_revision: u64,
    /// The placement policy of a folder.
    pub placement: Option<Vec<u8>>,
}

impl Node {
    pub fn name_text(&self) -> String {
        String::from_utf8_lossy(&self.name).into_owned()
    }

    pub fn name_problem(&self) -> Option<names::NameProblem> {
        names::check(&self.name).err()
    }

    pub fn is_system(&self) -> bool {
        self.flags & FLAG_SYSTEM != 0
    }

    pub fn current_version(&self) -> Option<&VersionEntry> {
        self.current.map(|i| &self.versions[i])
    }

    /// Versions that are kept but not current, oldest first.
    pub fn retained_versions(&self) -> impl Iterator<Item = &VersionEntry> {
        let current = self.current;
        self.versions
            .iter()
            .enumerate()
            .filter(move |(i, v)| Some(*i) != current && !v.purged)
            .map(|(_, v)| v)
    }
}

/// The catalog at one revision.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub root: Option<Id>,
    pub nodes: BTreeMap<Id, Node>,
    pub storage_roots: Vec<StorageRoot>,
    /// Operations that broke a rule and were not applied, with the reason.
    pub anomalies: Vec<String>,
    /// The last revision that was applied.
    pub revision: u64,
}

/// Why replay stopped before the requested revision.
#[derive(Clone, Debug)]
pub struct ReplayStop {
    pub revision: u64,
    pub error: ArchiveError,
}

/// Finds the catalog key of a scope and access epoch from the revisions of
/// the chain and from supplementary envelopes.
pub struct CatalogKeys<'a> {
    pub keyring: &'a KeyRing,
    pub envelopes: &'a [KeyEnvelopeRecord],
    keys: BTreeMap<(Id, u64), Identity>,
}

impl<'a> CatalogKeys<'a> {
    pub fn new(keyring: &'a KeyRing, envelopes: &'a [KeyEnvelopeRecord]) -> Self {
        Self {
            keyring,
            envelopes,
            keys: BTreeMap::new(),
        }
    }

    pub(crate) fn learn(&mut self, rev: &OpenedRevision) {
        for k in &rev.revision.catalog_keys {
            if self.keys.contains_key(&(k.scope_id, k.access_epoch)) {
                continue;
            }
            if let Some(id) = self.keyring.open(&k.envelope, k.scope_id) {
                self.keys.insert((k.scope_id, k.access_epoch), id);
            }
        }
        for env in self
            .envelopes
            .iter()
            .filter(|e| e.owner_digest == rev.digest)
        {
            let scope = rev.revision.scope_id;
            let epoch = rev.revision.access_epoch;
            if self.keys.contains_key(&(scope, epoch)) {
                continue;
            }
            if let Some(id) = self.keyring.open(&env.envelope, scope) {
                self.keys.insert((scope, epoch), id);
            }
        }
    }

    /// The catalog key of a scope and access epoch, when learned.
    pub fn get(&self, scope: Id, epoch: u64) -> Option<&Identity> {
        self.keys.get(&(scope, epoch))
    }
}

/// Decrypts the body of one revision.
pub fn open_body(rev: &OpenedRevision, keys: &mut CatalogKeys) -> Result<RevisionBody> {
    keys.learn(rev);
    let r = &rev.revision;
    let key = keys.get(r.scope_id, r.access_epoch).ok_or_else(|| {
        ArchiveError::wrong_key(format!(
            "no key opens the catalog of revision {} (access epoch {}, recovery epoch {})",
            r.number, r.access_epoch, r.recovery_epoch
        ))
    })?;
    let plain = crypto::open(&r.body, &[key], crate::encoding::MAX_RECORD_BYTES)
        .map_err(|e| e.context(format!("revision {} body", r.number)))?;
    RevisionBody::decode(&plain).map_err(|e| e.context(format!("revision {} body", r.number)))
}

impl Catalog {
    /// Applies the revisions of a chain in order. Replay stops at the first
    /// revision whose body cannot be opened or that breaks a rule of
    /// authority, and returns why.
    pub fn replay<'r>(
        chain: impl IntoIterator<Item = (&'r OpenedRevision, u64)>,
        keys: &mut CatalogKeys,
    ) -> (Catalog, Option<ReplayStop>) {
        Catalog::default().replay_on(chain, keys)
    }

    /// Applies more revisions to a catalog, as [`Catalog::replay`] does.
    pub fn replay_on<'r>(
        self,
        chain: impl IntoIterator<Item = (&'r OpenedRevision, u64)>,
        keys: &mut CatalogKeys,
    ) -> (Catalog, Option<ReplayStop>) {
        let mut catalog = self;
        for (rev, signer_caps) in chain {
            let body = match open_body(rev, keys) {
                Ok(body) => body,
                Err(error) => {
                    return (
                        catalog,
                        Some(ReplayStop {
                            revision: rev.revision.number,
                            error,
                        }),
                    )
                }
            };
            if let Err(error) = catalog.apply(rev, &body, signer_caps) {
                return (
                    catalog,
                    Some(ReplayStop {
                        revision: rev.revision.number,
                        error,
                    }),
                );
            }
        }
        (catalog, None)
    }

    /// Applies one revision. A breach of authority or of a manifest binding
    /// makes the whole revision invalid. A breach of a tree rule skips only
    /// that operation and is recorded as an anomaly.
    pub fn apply(
        &mut self,
        rev: &OpenedRevision,
        body: &RevisionBody,
        signer_caps: u64,
    ) -> Result<()> {
        let r = &rev.revision;
        for op in &body.operations {
            let needed = op.kind.needs();
            if signer_caps & needed == 0 {
                return Err(ArchiveError::invalid(format!(
                    "revision {} has a {:?} operation but its signer lacks the {} capability",
                    r.number,
                    op.kind,
                    caps::names(needed)
                )));
            }
            if let Some(d) = &op.manifest_digest {
                if !r.manifest_digests.contains(d) {
                    return Err(ArchiveError::invalid(format!(
                        "revision {} references manifest {} that its signed header does not bind",
                        r.number,
                        d.short()
                    )));
                }
            }
        }
        // A storage root is the owner's word on where the archive lives.
        if !body.storage_roots.is_empty() && signer_caps & caps::MANAGE == 0 {
            return Err(ArchiveError::invalid(format!(
                "revision {} adds a storage root but its signer lacks the manage capability",
                r.number
            )));
        }
        // Nothing from here on makes the whole revision invalid.
        for op in &body.operations {
            if let Err(reason) = self.apply_op(r.number, op) {
                self.anomalies.push(format!(
                    "revision {}: {:?} of node {}: {reason}",
                    r.number, op.kind, op.node_id
                ));
            }
        }
        self.storage_roots
            .extend(body.storage_roots.iter().cloned());
        self.revision = r.number;
        Ok(())
    }

    fn apply_op(&mut self, number: u64, op: &Operation) -> std::result::Result<(), String> {
        match op.kind {
            OpKind::CreateRoot => {
                if number != 1 || self.root.is_some() {
                    return Err("only revision 1 creates the root".into());
                }
                self.insert_new(op, NodeKind::Folder, Id::ZERO, Vec::new(), number)?;
                self.root = Some(op.node_id);
            }
            OpKind::CreateFolder | OpKind::CreateFile => {
                let parent = op.parent_id.ok_or("no parent")?;
                self.require_folder(parent)?;
                let name = op.name.clone().ok_or("no name")?;
                if op.kind == OpKind::CreateFile {
                    self.require_new_version(op.version_id.ok_or("no version")?)?;
                    op.manifest_digest.ok_or("no manifest")?;
                }
                let kind = if op.kind == OpKind::CreateFolder {
                    NodeKind::Folder
                } else {
                    NodeKind::File
                };
                self.insert_new(op, kind, parent, name, number)?;
                if kind == NodeKind::File {
                    let version = VersionEntry {
                        version_id: op.version_id.ok_or("no version")?,
                        manifest_digest: op.manifest_digest.ok_or("no manifest")?,
                        revision: number,
                        purged: false,
                    };
                    let node = self.nodes.get_mut(&op.node_id).expect("inserted");
                    node.versions.push(version);
                    node.current = Some(0);
                    node.current_since = number;
                }
            }
            OpKind::AddVersion => {
                let version_id = op.version_id.ok_or("no version")?;
                let digest = op.manifest_digest.ok_or("no manifest")?;
                self.require_new_version(version_id)?;
                let node = self.file_mut(op.node_id)?;
                node.versions.push(VersionEntry {
                    version_id,
                    manifest_digest: digest,
                    revision: number,
                    purged: false,
                });
                node.current = Some(node.versions.len() - 1);
                node.current_since = number;
            }
            OpKind::Rename => {
                let name = op.name.clone().ok_or("no name")?;
                self.live_mut(op.node_id)?.name = name;
            }
            OpKind::Move => {
                let parent = op.parent_id.ok_or("no parent")?;
                self.require_folder(parent)?;
                if self.is_ancestor_or_self(op.node_id, parent) {
                    return Err("the move would make a folder its own descendant".into());
                }
                self.live_mut(op.node_id)?.parent = parent;
            }
            OpKind::Trash => {
                let node = self.live_mut(op.node_id)?;
                if node.trashed.is_some() {
                    return Err("the node is already in trash".into());
                }
                node.trashed = Some(Trashed {
                    revision: number,
                    original_parent: node.parent,
                });
            }
            OpKind::RestoreFromTrash => {
                let trashed = self
                    .live_mut(op.node_id)?
                    .trashed
                    .clone()
                    .ok_or("the node is not in trash")?;
                let parent = op.parent_id.unwrap_or(trashed.original_parent);
                self.require_folder(parent)?;
                if self.is_ancestor_or_self(op.node_id, parent) {
                    return Err("the restore would make a folder its own descendant".into());
                }
                let node = self.live_mut(op.node_id)?;
                node.trashed = None;
                node.parent = parent;
            }
            OpKind::RestoreVersion => {
                let version_id = op.version_id.ok_or("no version")?;
                let node = self.file_mut(op.node_id)?;
                let index = node
                    .versions
                    .iter()
                    .position(|v| v.version_id == version_id && !v.purged)
                    .ok_or("the version is not a retained version of this file")?;
                if Some(node.versions[index].manifest_digest) != op.manifest_digest {
                    return Err("the version restore names another manifest".into());
                }
                node.current = Some(index);
                node.current_since = number;
            }
            OpKind::Purge => {
                self.live_mut(op.node_id)?;
                match op.version_id {
                    Some(v) => {
                        let node = self.nodes.get_mut(&op.node_id).expect("found");
                        let index = node
                            .versions
                            .iter()
                            .position(|x| x.version_id == v)
                            .ok_or("unknown version")?;
                        node.versions[index].purged = true;
                        // A purged current version leaves no current version.
                        if node.current == Some(index) {
                            node.current = None;
                        }
                    }
                    None => {
                        // A purged node takes every descendant with it.
                        let gone: Vec<Id> = self
                            .nodes
                            .keys()
                            .copied()
                            .filter(|&id| self.is_ancestor_or_self(op.node_id, id))
                            .collect();
                        for id in gone {
                            let n = self.nodes.get_mut(&id).expect("listed");
                            n.purged = true;
                            n.current = None;
                            for v in &mut n.versions {
                                v.purged = true;
                            }
                        }
                    }
                }
            }
            OpKind::SetPlacement => {
                self.require_folder(op.node_id)?;
                let placement = op.placement.clone().ok_or("no placement policy")?;
                self.nodes.get_mut(&op.node_id).expect("folder").placement = Some(placement);
            }
        }
        Ok(())
    }

    fn insert_new(
        &mut self,
        op: &Operation,
        kind: NodeKind,
        parent: Id,
        name: Vec<u8>,
        number: u64,
    ) -> std::result::Result<(), String> {
        if self.nodes.contains_key(&op.node_id) || op.node_id.is_zero() {
            return Err("the node identifier is reused".into());
        }
        self.nodes.insert(
            op.node_id,
            Node {
                id: op.node_id,
                kind,
                parent,
                name,
                flags: op.flags,
                mtime_ns: op.mtime_ns,
                versions: Vec::new(),
                current: None,
                current_since: number,
                trashed: None,
                purged: false,
                created_revision: number,
                placement: None,
            },
        );
        Ok(())
    }

    /// A version identifier is used once in a vault.
    fn require_new_version(&self, version_id: Id) -> std::result::Result<(), String> {
        let used = |n: &Node| n.versions.iter().any(|v| v.version_id == version_id);
        if self.nodes.values().any(used) {
            return Err("the version identifier is reused".into());
        }
        Ok(())
    }

    fn require_folder(&self, id: Id) -> std::result::Result<(), String> {
        match self.nodes.get(&id) {
            Some(n) if n.kind == NodeKind::Folder && !n.purged => Ok(()),
            Some(_) => Err("the parent is not a folder".into()),
            None => Err("the parent does not exist".into()),
        }
    }

    fn live_mut(&mut self, id: Id) -> std::result::Result<&mut Node, String> {
        if Some(id) == self.root {
            return Err("the root cannot change".into());
        }
        match self.nodes.get_mut(&id) {
            Some(n) if !n.purged => Ok(n),
            Some(_) => Err("the node is purged".into()),
            None => Err("unknown node".into()),
        }
    }

    fn file_mut(&mut self, id: Id) -> std::result::Result<&mut Node, String> {
        let node = self.live_mut(id)?;
        if node.kind != NodeKind::File {
            return Err("the node is not a file".into());
        }
        Ok(node)
    }

    /// True when `ancestor` is `node` or one of its ancestors.
    pub fn is_ancestor_or_self(&self, ancestor: Id, node: Id) -> bool {
        let mut at = Some(node);
        let mut steps = 0;
        while let Some(id) = at {
            if id == ancestor {
                return true;
            }
            steps += 1;
            if steps > self.nodes.len() + 1 {
                return true;
            }
            at = self
                .nodes
                .get(&id)
                .map(|n| n.parent)
                .filter(|p| !p.is_zero());
        }
        false
    }

    /// The namespace image of a snapshot (format section 17) and the
    /// manifest digests that it names, ascending.
    pub fn image(&self) -> (Vec<u8>, Vec<Digest>) {
        let mut digests = std::collections::BTreeSet::new();
        let mut nodes = Vec::new();
        for n in self.nodes.values().filter(|n| !n.purged) {
            let is_root = Some(n.id) == self.root;
            let mut e = Encoder::new();
            e.bytes(1, &n.id.0).u64(
                2,
                if is_root {
                    1
                } else if n.kind == NodeKind::Folder {
                    2
                } else {
                    3
                },
            );
            if !is_root {
                e.bytes(3, &n.parent.0).bytes(4, &n.name);
            }
            e.u64(5, n.flags & FLAG_SYSTEM);
            if let Some(t) = n.mtime_ns {
                e.i64(6, t);
            }
            let live: Vec<&VersionEntry> = n.versions.iter().filter(|v| !v.purged).collect();
            for v in &live {
                digests.insert(v.manifest_digest);
            }
            e.list(
                7,
                live.iter().map(|v| {
                    let mut ve = Encoder::new();
                    ve.bytes(1, &v.version_id.0)
                        .bytes(2, &v.manifest_digest.0)
                        .u64(3, v.revision);
                    ve.finish()
                }),
            );
            if let Some(c) = n.current_version() {
                e.bytes(8, &c.version_id.0);
            }
            if let Some(t) = &n.trashed {
                let mut te = Encoder::new();
                te.u64(1, t.revision).bytes(2, &t.original_parent.0);
                e.nested(9, &te);
            }
            if let Some(p) = &n.placement {
                e.bytes(10, p);
            }
            nodes.push(e.finish());
        }
        let mut body = Encoder::new();
        body.list(1, nodes);
        (body.finish(), digests.into_iter().collect())
    }

    /// The children of a folder in the order of their name bytes.
    pub fn children(&self, folder: Id) -> Vec<&Node> {
        let mut out: Vec<&Node> = self
            .nodes
            .values()
            .filter(|n| n.parent == folder && Some(n.id) != self.root)
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        out
    }

    /// True when the node or one of its ancestors is in trash.
    pub fn in_trash(&self, id: Id) -> bool {
        let mut at = Some(id);
        let mut steps = 0;
        while let Some(i) = at {
            let Some(n) = self.nodes.get(&i) else {
                return false;
            };
            if n.trashed.is_some() {
                return true;
            }
            steps += 1;
            if steps > self.nodes.len() {
                return false;
            }
            at = Some(n.parent).filter(|p| !p.is_zero());
        }
        false
    }

    /// The path of names from the root, as text for display.
    pub fn display_path(&self, id: Id) -> String {
        let mut parts = Vec::new();
        let mut at = Some(id);
        let mut steps = 0;
        while let Some(i) = at {
            if Some(i) == self.root {
                break;
            }
            let Some(n) = self.nodes.get(&i) else { break };
            parts.push(n.name_text());
            steps += 1;
            if steps > self.nodes.len() {
                break;
            }
            at = Some(n.parent).filter(|p| !p.is_zero());
        }
        parts.reverse();
        format!("/{}", parts.join("/"))
    }

    /// True when a node or a folder above it carries the system mark.
    pub fn in_system(&self, id: Id) -> bool {
        let mut at = Some(id);
        for _ in 0..=self.nodes.len() {
            let Some(n) = at.and_then(|i| self.nodes.get(&i)) else {
                return false;
            };
            if n.is_system() {
                return true;
            }
            at = Some(n.parent);
        }
        false
    }

    /// Finds a node by a path of names from the root, also in trash. A live
    /// entry goes before one in trash that has the same name.
    pub fn lookup_with_trash(&self, path: &str) -> Option<Id> {
        let mut at = self.root?;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            at = self
                .children(at)
                .into_iter()
                .filter(|n| n.name == part.as_bytes() && !n.purged)
                .min_by_key(|n| n.trashed.is_some())?
                .id;
        }
        Some(at)
    }

    /// Finds a live node by a path of names from the root.
    pub fn lookup(&self, path: &str) -> Option<Id> {
        let mut at = self.root?;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let child = self
                .children(at)
                .into_iter()
                .find(|n| n.name == part.as_bytes() && n.trashed.is_none() && !n.purged)?;
            at = child.id;
        }
        Some(at)
    }
}
