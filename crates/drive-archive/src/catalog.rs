//! Catalog replay: the tree of nodes and versions at one revision, built
//! from decrypted revision bodies. Readers validate the tree defensively,
//! because an authorized writer can still write invalid data.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::crypto::{self, Identity};
use crate::encoding::{decode, Encoder};
use crate::error::{ArchiveError, ErrorKind, Result};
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
    /// The last revision that made another version current instead of this
    /// one. A catalog that began at a snapshot does not know earlier ones.
    pub replaced: Option<u64>,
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

    /// Makes the version at `index` current at revision `number`.
    fn make_current(&mut self, index: usize, number: u64) {
        if let Some(old) = self.current.filter(|old| *old != index) {
            self.versions[old].replaced = Some(number);
        }
        self.current = Some(index);
        self.current_since = number;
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

/// The nodes in one part of a kept catalog.
const PART_NODES: usize = 4096;

fn node_part(n: &Node) -> Vec<u8> {
    let mut e = Encoder::new();
    e.bytes(1, &n.id.0)
        .u64(2, (n.kind == NodeKind::File).into())
        .bytes(3, &n.parent.0)
        .bytes(4, &n.name)
        .u64(5, n.flags);
    if let Some(t) = n.mtime_ns {
        e.i64(6, t);
    }
    e.list(
        7,
        n.versions.iter().map(|v| {
            let mut ve = Encoder::new();
            ve.bytes(1, &v.version_id.0)
                .bytes(2, &v.manifest_digest.0)
                .u64(3, v.revision)
                .u64(4, v.purged.into());
            if let Some(r) = v.replaced {
                ve.u64(5, r);
            }
            ve.finish()
        }),
    );
    if let Some(i) = n.current {
        e.u64(8, i as u64);
    }
    e.u64(9, n.current_since);
    if let Some(t) = &n.trashed {
        let mut te = Encoder::new();
        te.u64(1, t.revision).bytes(2, &t.original_parent.0);
        e.nested(10, &te);
    }
    e.u64(11, n.purged.into()).u64(12, n.created_revision);
    if let Some(p) = &n.placement {
        e.bytes(13, p);
    }
    e.finish()
}

fn part_node(f: &crate::encoding::Fields) -> Result<Node> {
    let versions = f
        .list(7)?
        .into_iter()
        .map(|item| {
            let v = f.nested(item, "kept version")?;
            Ok(VersionEntry {
                version_id: v.id(1)?,
                manifest_digest: v.digest(2)?,
                revision: v.u64(3)?,
                purged: v.u64(4)? != 0,
                replaced: v.opt_u64(5)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let current = f.opt_u64(8)?.map(|i| i as usize);
    if current.is_some_and(|i| i >= versions.len()) {
        return Err(ArchiveError::malformed("a kept node lacks its version"));
    }
    let trashed = match f.get(10) {
        None => None,
        Some(_) => {
            let t = f.nested_field(10, "kept trash")?;
            Some(Trashed {
                revision: t.u64(1)?,
                original_parent: t.id(2)?,
            })
        }
    };
    Ok(Node {
        id: f.id(1)?,
        kind: if f.u64(2)? == 1 {
            NodeKind::File
        } else {
            NodeKind::Folder
        },
        parent: f.id(3)?,
        name: f.bytes(4)?.to_vec(),
        flags: f.u64(5)?,
        mtime_ns: f.opt_i64(6)?,
        versions,
        current,
        current_since: f.u64(9)?,
        trashed,
        purged: f.u64(11)? != 0,
        created_revision: f.u64(12)?,
        placement: f.get(13).map(<[u8]>::to_vec),
    })
}

/// The catalog at one revision.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub root: Option<Id>,
    /// Shared between catalogs, so that a copy of one costs little.
    pub nodes: BTreeMap<Id, Arc<Node>>,
    pub storage_roots: Vec<StorageRoot>,
    /// Operations that broke a rule and were not applied, with the reason.
    pub anomalies: Vec<String>,
    /// The last revision that was applied.
    pub revision: u64,
    /// Every version identifier that was ever used. A purge frees none.
    used_versions: HashSet<Id>,
    /// Every node but the root by its parent and the hash of its collision
    /// key, so that one name is found without a look at every node.
    names: BTreeSet<(Id, u64, Id)>,
}

/// Two keys can share a hash, so what the index gives is compared again.
fn name_hash(key: &str) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write(key.as_bytes());
    h.finish()
}

fn index_entry(n: &Node) -> (Id, u64, Id) {
    let key = names::collision_key(&n.name_text());
    (n.parent, name_hash(&key), n.id)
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
            // Anybody who can write to a source can put such a record there,
            // so its key counts only when it opens this revision.
            if let Some(id) = self.keyring.open(&env.envelope, scope) {
                let limit = crate::encoding::MAX_RECORD_BYTES;
                if crypto::open(&rev.revision.body, &[&id], limit).is_ok() {
                    self.keys.insert((scope, epoch), id);
                }
            }
        }
    }

    pub(crate) fn insert(&mut self, scope: Id, epoch: u64, key: Identity) {
        self.keys.insert((scope, epoch), key);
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
    // The key is right, so a body that it does not open, or that does not
    // decode, makes the revision invalid as a forbidden operation does.
    let invalid = |e: ArchiveError| {
        let kind = match e.kind {
            ErrorKind::Unsupported => ErrorKind::Unsupported,
            _ => ErrorKind::Invalid,
        };
        ArchiveError::new(kind, e.message).context(format!("revision {} body", r.number))
    };
    let plain =
        crypto::open(&r.body, &[key], crate::encoding::MAX_RECORD_BYTES).map_err(invalid)?;
    RevisionBody::decode(&plain).map_err(invalid)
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
        Self::authorized(rev, body, signer_caps)?;
        self.apply_authorized(rev.revision.number, body);
        Ok(())
    }

    /// Whether a revision breaks no rule of authority and binds every
    /// manifest that it names.
    pub(crate) fn authorized(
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
        // A storage root says where the archive lives.
        if !body.storage_roots.is_empty() && signer_caps & caps::MANAGE == 0 {
            return Err(ArchiveError::invalid(format!(
                "revision {} adds a storage root but its signer lacks the manage capability",
                r.number
            )));
        }
        Ok(())
    }

    /// Applies the body of an authorized revision. Nothing here makes the
    /// whole revision invalid.
    pub(crate) fn apply_authorized(&mut self, number: u64, body: &RevisionBody) {
        for op in &body.operations {
            if let Err(reason) = self.apply_op(number, op) {
                self.anomalies.push(format!(
                    "revision {number}: {:?} of node {}: {reason}",
                    op.kind, op.node_id
                ));
            }
        }
        self.storage_roots
            .extend(body.storage_roots.iter().cloned());
        self.revision = number;
    }

    /// Whether every operation of a new revision `number` would apply. The
    /// error is the reason for which replay would skip the first that does
    /// not.
    pub fn check_operations(
        &self,
        number: u64,
        operations: &[Operation],
    ) -> std::result::Result<(), String> {
        if operations.is_empty() {
            return Ok(());
        }
        let mut next = self.excerpt(operations);
        operations
            .iter()
            .try_for_each(|op| next.apply_op(number, op))
    }

    /// The part of the catalog that these operations can read or change:
    /// the nodes that they name, with everything above them.
    fn excerpt(&self, operations: &[Operation]) -> Catalog {
        // A purge of a node takes everything below it.
        if operations
            .iter()
            .any(|o| o.kind == OpKind::Purge && o.version_id.is_none())
        {
            return self.clone();
        }
        let mut c = Catalog {
            root: self.root,
            revision: self.revision,
            ..Catalog::default()
        };
        let mut open: Vec<Id> = Vec::new();
        for op in operations {
            open.push(op.node_id);
            open.extend(op.parent_id);
            c.used_versions
                .extend(op.version_id.filter(|v| self.used_versions.contains(v)));
        }
        while let Some(id) = open.pop() {
            let Some(n) = self.nodes.get(&id) else {
                continue;
            };
            if c.nodes.insert(id, n.clone()).is_none() {
                open.push(n.parent);
                open.extend(n.trashed.as_ref().map(|t| t.original_parent));
            }
        }
        c
    }

    fn apply_op(&mut self, number: u64, op: &Operation) -> std::result::Result<(), String> {
        // Only its creation names the root.
        if Some(op.node_id) == self.root && op.kind != OpKind::CreateRoot {
            return Err("the root cannot change".into());
        }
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
                let kind = if op.kind == OpKind::CreateFolder {
                    NodeKind::Folder
                } else {
                    NodeKind::File
                };
                // Everything is checked before the node exists, so that a
                // refused operation leaves nothing behind.
                let version = match kind {
                    NodeKind::Folder => None,
                    NodeKind::File => Some(self.new_version(op, number)?),
                };
                self.insert_new(op, kind, parent, name, number)?;
                if let Some(version) = version {
                    self.used_versions.insert(version.version_id);
                    let node = self.node_mut(op.node_id).expect("inserted");
                    node.versions.push(version);
                    node.current = Some(0);
                    node.current_since = number;
                }
            }
            OpKind::AddVersion => {
                let version = self.new_version(op, number)?;
                let version_id = version.version_id;
                let node = self.file_mut(op.node_id)?;
                node.versions.push(version);
                node.make_current(node.versions.len() - 1, number);
                self.used_versions.insert(version_id);
            }
            OpKind::Rename => {
                let name = op.name.clone().ok_or("no name")?;
                self.place(op.node_id, |n| n.name = name)?;
            }
            OpKind::Move => {
                let parent = op.parent_id.ok_or("no parent")?;
                self.require_folder(parent)?;
                if self.is_ancestor_or_self(op.node_id, parent) {
                    return Err("the move would make a folder its own descendant".into());
                }
                self.place(op.node_id, |n| n.parent = parent)?;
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
                let node = self.live_mut(op.node_id)?;
                let trashed = node.trashed.as_ref().ok_or("the node is not in trash")?;
                let parent = op.parent_id.unwrap_or(trashed.original_parent);
                self.require_folder(parent)?;
                if self.is_ancestor_or_self(op.node_id, parent) {
                    return Err("the restore would make a folder its own descendant".into());
                }
                self.place(op.node_id, |n| {
                    n.trashed = None;
                    n.parent = parent;
                })?;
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
                node.make_current(index, number);
            }
            OpKind::Purge => {
                let node = self.nodes.get(&op.node_id).ok_or("unknown node")?;
                if node.purged {
                    return Err("the node is purged".into());
                }
                match op.version_id {
                    Some(v) => {
                        let node = self.node_mut(op.node_id).expect("found");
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
                            let n = self.node_mut(id).expect("listed");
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
                self.node_mut(op.node_id).expect("folder").placement = Some(placement);
            }
        }
        Ok(())
    }

    /// The version that an operation adds. Its identifier must be new.
    fn new_version(
        &self,
        op: &Operation,
        number: u64,
    ) -> std::result::Result<VersionEntry, String> {
        let version_id = op.version_id.ok_or("no version")?;
        let manifest_digest = op.manifest_digest.ok_or("no manifest")?;
        if self.used_versions.contains(&version_id) {
            return Err("the version identifier is reused".into());
        }
        Ok(VersionEntry {
            version_id,
            manifest_digest,
            revision: number,
            purged: false,
            replaced: None,
        })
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
        let node = Node {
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
        };
        if op.kind != OpKind::CreateRoot {
            self.names.insert(index_entry(&node));
        }
        self.nodes.insert(op.node_id, Arc::new(node));
        Ok(())
    }

    pub fn node(&self, id: Id) -> Option<&Node> {
        self.nodes.get(&id).map(|n| &**n)
    }

    fn node_mut(&mut self, id: Id) -> Option<&mut Node> {
        self.nodes.get_mut(&id).map(Arc::make_mut)
    }

    /// Changes the name or the parent of a live node.
    fn place(&mut self, id: Id, f: impl FnOnce(&mut Node)) -> std::result::Result<(), String> {
        let node = self.live_mut(id)?;
        let before = index_entry(node);
        f(node);
        let after = index_entry(node);
        self.names.remove(&before);
        self.names.insert(after);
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
        match self.node_mut(id) {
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

    /// The catalog of a snapshot image of revision `number`. Whatever a
    /// replay could not have left, and every other encoding, is refused.
    pub fn from_image(image: &[u8], number: u64) -> Result<Catalog> {
        let bad = |m: &str| ArchiveError::malformed(format!("the image {m}"));
        let in_range = |r: u64| (1..=number).contains(&r);
        let mut c = Catalog {
            revision: number,
            ..Catalog::default()
        };
        let f = decode(image, "snapshot image")?;
        f.check_known(&[1])?;
        for item in f.list(1)? {
            let n = f.nested(item, "snapshot node")?;
            n.check_known(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10])?;
            let id = n.id(1)?;
            let kind = n.u64(2)?;
            let (parent, name) = match kind {
                1 => (id, Vec::new()),
                2 | 3 => (n.id(3)?, n.bytes(4)?.to_vec()),
                _ => return Err(ArchiveError::unsupported("a snapshot node of a new kind")),
            };
            if kind == 1 && c.root.replace(id).is_some() {
                return Err(bad("has two roots"));
            }
            let mut versions = Vec::new();
            for v in n.list(7)? {
                let v = n.nested(v, "snapshot version")?;
                v.check_known(&[1, 2, 3])?;
                let entry = VersionEntry {
                    version_id: v.id(1)?,
                    manifest_digest: v.digest(2)?,
                    revision: v.u64(3)?,
                    purged: false,
                    replaced: None,
                };
                if !in_range(entry.revision) || !c.used_versions.insert(entry.version_id) {
                    return Err(bad("holds a version that no history gives"));
                }
                versions.push(entry);
            }
            let current = match n.get(8) {
                None => None,
                Some(_) => {
                    let id = n.id(8)?;
                    let at = versions.iter().position(|v| v.version_id == id);
                    Some(at.ok_or_else(|| bad("names a current version that it lacks"))?)
                }
            };
            let trashed = match n.get(9) {
                None => None,
                Some(_) => {
                    let t = n.nested_field(9, "snapshot trash")?;
                    t.check_known(&[1, 2])?;
                    Some(Trashed {
                        revision: t.u64(1)?,
                        original_parent: t.id(2)?,
                    })
                }
            };
            if trashed.as_ref().is_some_and(|t| !in_range(t.revision)) {
                return Err(bad("names a revision after its own"));
            }
            let node = Node {
                id,
                kind: if kind == 3 {
                    NodeKind::File
                } else {
                    NodeKind::Folder
                },
                parent,
                name,
                flags: n.u64(5)?,
                mtime_ns: match n.get(6) {
                    Some(_) => Some(n.i64(6)?),
                    None => None,
                },
                current_since: current.map_or(0, |i| versions[i].revision),
                created_revision: versions.first().map_or(number, |v| v.revision),
                versions,
                current,
                trashed,
                purged: false,
                placement: n.get(10).map(<[u8]>::to_vec),
            };
            if kind != 1 {
                c.names.insert(index_entry(&node));
            }
            if c.nodes.insert(id, Arc::new(node)).is_some() {
                return Err(bad("holds a node twice"));
            }
        }
        let root = c.root.ok_or_else(|| bad("has no root"))?;
        // Every node reaches the root through folders.
        let mut reached = HashSet::from([root]);
        for id in c.nodes.keys() {
            let (mut at, mut way) = (*id, Vec::new());
            while !reached.contains(&at) {
                way.push(at);
                let up = c.nodes[&at].parent;
                if way.len() > c.nodes.len()
                    || c.nodes.get(&up).is_none_or(|p| p.kind != NodeKind::Folder)
                {
                    return Err(bad("holds a node outside its tree"));
                }
                at = up;
            }
            reached.extend(way);
        }
        if c.image().0 != image {
            return Err(bad("is not in its one encoding"));
        }
        Ok(c)
    }

    /// Everything that replay left, in parts, for the cache of a device. It
    /// is no part of the archive format: only the same device reads it, and
    /// [`Catalog::from_parts`] gives the same catalog again.
    pub fn parts(&self) -> Vec<Vec<u8>> {
        let mut head = Encoder::new();
        head.u64(1, self.revision);
        if let Some(root) = self.root {
            head.bytes(2, &root.0);
        }
        head.list(3, &self.anomalies);
        head.list(
            4,
            self.storage_roots.iter().map(|r| {
                let mut e = Encoder::new();
                e.bytes(1, &r.target_id.0)
                    .text(2, &r.kind)
                    .text(3, &r.location_hint);
                e.finish()
            }),
        );
        let nodes: Vec<&Arc<Node>> = self.nodes.values().collect();
        let list = nodes.chunks(PART_NODES).map(|part| {
            let mut e = Encoder::new();
            e.list(1, part.iter().map(|n| node_part(n)));
            e.finish()
        });
        std::iter::once(head.finish()).chain(list).collect()
    }

    /// The catalog of [`Catalog::parts`].
    pub fn from_parts<P: AsRef<[u8]>>(parts: &[P]) -> Result<Catalog> {
        let bad = || ArchiveError::malformed("the kept catalog does not parse");
        let (head, nodes) = parts.split_first().ok_or_else(bad)?;
        let f = decode(head.as_ref(), "kept catalog")?;
        let mut c = Catalog {
            revision: f.u64(1)?,
            root: f.opt_id(2)?,
            ..Catalog::default()
        };
        for a in f.list(3)? {
            c.anomalies.push(String::from_utf8_lossy(a).into_owned());
        }
        for item in f.list(4)? {
            let r = f.nested(item, "kept storage root")?;
            c.storage_roots.push(StorageRoot {
                target_id: r.id(1)?,
                kind: r.text(2)?.into(),
                location_hint: r.text(3)?.into(),
            });
        }
        for part in nodes {
            let f = decode(part.as_ref(), "kept nodes")?;
            for item in f.list(1)? {
                let node = part_node(&f.nested(item, "kept node")?)?;
                c.used_versions
                    .extend(node.versions.iter().map(|v| v.version_id));
                if Some(node.id) != c.root {
                    c.names.insert(index_entry(&node));
                }
                c.nodes.insert(node.id, Arc::new(node));
            }
        }
        Ok(c)
    }

    /// The children of a folder in the order of their name bytes.
    pub fn children(&self, folder: Id) -> Vec<&Node> {
        self.indexed(folder, 0, u64::MAX)
    }

    /// The children of a folder whose names are `name` or differ from it
    /// only in what a collision key folds, in the order of
    /// [`Catalog::children`].
    pub fn children_like(&self, folder: Id, name: &str) -> Vec<&Node> {
        let key = names::collision_key(name);
        let hash = name_hash(&key);
        let mut out = self.indexed(folder, hash, hash);
        out.retain(|n| names::collision_key(&n.name_text()) == key);
        out
    }

    fn indexed(&self, folder: Id, from: u64, to: u64) -> Vec<&Node> {
        let mut out: Vec<&Node> = self
            .names
            .range((folder, from, Id::ZERO)..=(folder, to, Id([0xff; 16])))
            .map(|(_, _, id)| &*self.nodes[id])
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        out
    }

    /// The children of every folder, each in the order of
    /// [`Catalog::children`], for a walk over the whole tree.
    pub fn child_index(&self) -> HashMap<Id, Vec<&Node>> {
        let mut out: HashMap<Id, Vec<&Node>> = HashMap::new();
        for n in self.nodes.values().filter(|n| Some(n.id) != self.root) {
            out.entry(n.parent).or_default().push(n);
        }
        for list in out.values_mut() {
            list.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        }
        out
    }

    /// The nodes of the reserved system area and everything below them.
    pub fn system_area(&self) -> HashSet<Id> {
        let index = self.child_index();
        let mut work: Vec<Id> = self
            .nodes
            .values()
            .filter(|n| n.is_system())
            .map(|n| n.id)
            .collect();
        let mut out = HashSet::new();
        while let Some(id) = work.pop() {
            if out.insert(id) {
                work.extend(index.get(&id).into_iter().flatten().map(|n| n.id));
            }
        }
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

    /// Finds a node by a path of names from the root, also in trash. A live
    /// entry goes before one in trash with its name.
    pub fn lookup_with_trash(&self, path: &str) -> Option<Id> {
        let mut at = self.root?;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            at = self
                .children_like(at, part)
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
                .children_like(at, part)
                .into_iter()
                .find(|n| n.name == part.as_bytes() && n.trashed.is_none() && !n.purged)?;
            at = child.id;
        }
        Some(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u64) -> Id {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&(n + 1).to_be_bytes());
        Id(b)
    }

    fn op(kind: OpKind, node: Id, parent: Option<Id>, version: Option<Id>) -> Operation {
        let mut op = Operation::new(kind, node);
        op.parent_id = parent;
        op.name = Some(b"name".to_vec());
        op.version_id = version;
        op.manifest_digest = version.map(|v| Digest::of(&v.0));
        op
    }

    fn with_root() -> Catalog {
        let mut c = Catalog::default();
        c.apply_op(1, &op(OpKind::CreateRoot, id(0), None, None))
            .unwrap();
        c
    }

    #[test]
    fn a_name_is_found_after_every_way_to_place_it() {
        let mut c = with_root();
        let (root, a, f) = (id(0), id(1), id(3));
        let named = |kind, node, parent, name: &str| {
            let mut o = op(kind, node, parent, None);
            o.name = Some(name.as_bytes().to_vec());
            o
        };
        let slow = |c: &Catalog, folder: Id| {
            let mut all: Vec<Id> = c
                .nodes
                .values()
                .filter(|n| n.parent == folder)
                .map(|n| n.id)
                .collect();
            all.sort();
            let mut fast: Vec<Id> = c.children(folder).iter().map(|n| n.id).collect();
            fast.sort();
            assert_eq!(all, fast);
        };
        for o in [
            named(OpKind::CreateFolder, a, Some(root), "Photos"),
            named(OpKind::CreateFolder, f, Some(root), "caf\u{e9}"),
            named(OpKind::Rename, f, None, "Tea"),
            op(OpKind::Move, f, Some(a), None),
            op(OpKind::Trash, f, None, None),
            op(OpKind::RestoreFromTrash, f, Some(root), None),
        ] {
            assert!(
                c.check_operations(2, std::slice::from_ref(&o)).is_ok(),
                "{o:?}"
            );
            c.apply_op(2, &o).unwrap();
            slow(&c, root);
            slow(&c, a);
        }
        assert_eq!(c.lookup("/Tea"), Some(f));
        assert_eq!(c.lookup("/tea"), None);
        assert_eq!(c.children_like(root, "TEA")[0].id, f);
        assert!(c.children_like(root, "caf\u{e9}").is_empty());
        let again = Catalog::from_image(&c.image().0, 2).unwrap();
        assert_eq!(again.lookup("/Tea"), Some(f));
        assert_eq!(again.children(root).len(), 2);
        // A move into a folder of its own is refused also when only a part
        // of the catalog is looked at.
        c.apply_op(3, &op(OpKind::Move, f, Some(a), None)).unwrap();
        assert!(c
            .check_operations(4, &[op(OpKind::Move, a, Some(f), None)])
            .is_err());
    }

    #[test]
    fn refused_operations_leave_the_tree_as_it_was() {
        let mut c = with_root();
        let root = id(0);
        let (a, b, f) = (id(1), id(2), id(3));
        c.apply_op(2, &op(OpKind::CreateFolder, a, Some(root), None))
            .unwrap();
        c.apply_op(3, &op(OpKind::CreateFolder, b, Some(a), None))
            .unwrap();
        c.apply_op(4, &op(OpKind::CreateFile, f, Some(a), Some(id(9))))
            .unwrap();
        c.apply_op(5, &op(OpKind::Trash, a, None, None)).unwrap();
        let before = c.image();
        let mut no_manifest = op(OpKind::CreateFile, id(4), Some(root), Some(id(10)));
        no_manifest.manifest_digest = None;
        for refused in [
            op(OpKind::Purge, root, None, None),
            op(OpKind::Trash, root, None, None),
            op(OpKind::Move, root, Some(b), None),
            op(OpKind::SetPlacement, root, None, None),
            op(OpKind::CreateFile, id(4), Some(root), Some(id(9))),
            op(OpKind::CreateFile, id(4), Some(root), None),
            no_manifest,
            op(OpKind::AddVersion, f, None, Some(id(9))),
            op(OpKind::RestoreFromTrash, a, Some(b), None),
            op(OpKind::RestoreFromTrash, a, Some(a), None),
        ] {
            assert!(c.apply_op(6, &refused).is_err(), "{refused:?}");
            assert_eq!(c.image(), before, "{refused:?}");
        }
        // A purge does not free the identifier.
        c.apply_op(7, &op(OpKind::Purge, a, None, None)).unwrap();
        assert!(c
            .apply_op(8, &op(OpKind::CreateFile, id(4), Some(root), Some(id(9))))
            .is_err());
        assert!(!c.nodes.contains_key(&id(4)));
        // What a device keeps of it says all of this too.
        c.anomalies.push("one".into());
        let kept = Catalog::from_parts(&c.parts()).unwrap();
        assert_eq!(format!("{:?}", kept.nodes), format!("{:?}", c.nodes));
        assert_eq!((kept.root, kept.revision), (c.root, c.revision));
        assert_eq!((&kept.names, &kept.anomalies), (&c.names, &c.anomalies));
        assert_eq!(kept.used_versions, c.used_versions);
    }

    #[test]
    fn a_trashed_item_does_not_return_into_a_purged_folder() {
        let mut c = with_root();
        let (a, f) = (id(1), id(3));
        c.apply_op(2, &op(OpKind::CreateFolder, a, Some(id(0)), None))
            .unwrap();
        c.apply_op(3, &op(OpKind::CreateFile, f, Some(a), Some(id(9))))
            .unwrap();
        c.apply_op(4, &op(OpKind::Trash, f, None, None)).unwrap();
        c.apply_op(5, &op(OpKind::Move, f, Some(id(0)), None))
            .unwrap();
        c.apply_op(6, &op(OpKind::Purge, a, None, None)).unwrap();
        assert!(c
            .apply_op(7, &op(OpKind::RestoreFromTrash, f, None, None))
            .is_err());
        assert!(c.nodes[&f].trashed.is_some());
    }

    /// The cost of an added version does not grow with the vault. The bound
    /// is wide enough for a busy machine and a build without optimization;
    /// a scan of every version takes minutes here.
    #[test]
    fn the_system_area_is_found_in_one_walk() {
        const N: u64 = 20_000;
        let mut c = with_root();
        let mut system = op(OpKind::CreateFolder, id(1), Some(id(0)), None);
        system.flags = FLAG_SYSTEM;
        c.apply_op(2, &system).unwrap();
        c.apply_op(2, &op(OpKind::CreateFolder, id(2), Some(id(1)), None))
            .unwrap();
        for i in 3..N {
            // Every other file is below the system folder, two levels down.
            let parent = if i % 2 == 0 { 0 } else { 2 };
            c.apply_op(
                2,
                &op(OpKind::CreateFile, id(i), Some(id(parent)), Some(id(i))),
            )
            .unwrap();
        }
        let started = std::time::Instant::now();
        let area = c.system_area();
        let took = started.elapsed();
        println!("the system area of {N} nodes in {took:?}");
        assert!(took.as_secs() < 2, "{took:?}");
        assert!(area.contains(&id(1)) && area.contains(&id(3)) && !area.contains(&id(4)));
        assert_eq!(
            area.len() as u64,
            2 + (3..N).filter(|i| i % 2 == 1).count() as u64
        );
    }

    #[test]
    fn adding_versions_does_not_scan_the_vault() {
        const N: u64 = 20_000;
        let mut c = with_root();
        for i in 1..=N {
            c.apply_op(2, &op(OpKind::CreateFile, id(i), Some(id(0)), Some(id(i))))
                .unwrap();
        }
        let started = std::time::Instant::now();
        for i in 1..=N {
            c.apply_op(3, &op(OpKind::AddVersion, id(i), None, Some(id(N + i))))
                .unwrap();
        }
        let took = started.elapsed();
        println!("{N} added versions in {took:?}");
        assert!(took.as_secs() < 5, "{took:?}");
        assert!(c.nodes[&id(N)].versions.len() == 2);
    }
}
