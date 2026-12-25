//! The import of an old vault into the new one of this computer
//! (RecoveredImport): the old archive is read with its kit, and every
//! retained version goes through the normal upload path, oldest first,
//! without plaintext on the disk. What is done is decided by the catalog of
//! the new vault; the journal keeps the request and the segments that the
//! service confirmed.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use age::secrecy::{ExposeSecret, SecretString};
use drive_archive::archive::Archive;
use drive_archive::catalog::{Catalog, NodeKind, VersionEntry};
use drive_archive::crypto::Identity;
use drive_archive::model::{
    caps, Manifest, ManifestSecret, OpKind, Operation, SegmentRef, SegmentSecret,
};
use drive_archive::recover::{Finding, Findings, Opened};
use drive_archive::{names, ArchiveError, Digest, ErrorKind, Id};
use drive_client::view::{commit_all, has_caps, numbered};
use drive_client::{seal_segment, Session, SourceHasher, StagedVersion};
use drive_remote::http::Meter;
use drive_remote::imported::{self, Imported, Origin, IMPORTED_NAME};
use drive_remote::RemoteStore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::daemon::{plain_lengths, read_kit, Daemon, Stop, KIT_PROTECTED, SAVING};
use crate::journal::Journal;
use crate::old::{is_away, reasons, Closed, Place, NEEDS_KEYS};
use crate::paths::write_private;
use crate::schedule::JobMeter;

/// The new folders of one signed revision.
const FOLDERS: usize = 500;
/// The versions of one signed revision, and about their bytes.
const GROUP: usize = 32;
const GROUP_BYTES: u64 = 64 << 20;
/// The versions that move at once.
const WORKERS: usize = 4;
/// The number of the import among the jobs that share the line.
const LINE: i64 = -1;
/// The problems of one answer.
const PAGE: usize = 200;
/// How long one read of the old storage is tried again before the import
/// waits.
const PATIENCE: Duration = Duration::from_secs(15);
/// The commit of a group found that another device changed something.
const AGAIN: &str = "importAgain";

/// What was asked for, as the journal keeps it, sealed. The passphrase of the
/// kit is not part of it.
#[derive(Clone, Serialize, Deserialize)]
struct Request {
    #[serde(flatten)]
    place: Place,
    /// Only a look was asked for.
    #[serde(default)]
    check: bool,
    /// Something was written into the new vault.
    began: bool,
}

/// A version that did not come along.
#[derive(Clone, Serialize, Deserialize)]
struct Problem {
    /// Its identifier in the old vault.
    version: String,
    path: String,
    revision: u64,
    /// It was the current one there.
    current: bool,
    reason: String,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Done {
    versions: u64,
    versions_done: u64,
    bytes: u64,
    bytes_done: u64,
}

/// What the journal keeps of an import.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Kept {
    state: String,
    reason: String,
    request: Option<Request>,
    /// What the old vault holds.
    holds: Value,
    done: Done,
    problems: Vec<Problem>,
}

/// The one import of this computer.
#[derive(Default)]
pub(crate) struct Import {
    kept: Kept,
    /// In memory only, for as long as the import lasts.
    passphrase: Option<SecretString>,
    old: Option<Arc<Old>>,
    /// Of the thread that is at work.
    meter: Option<Arc<JobMeter>>,
    retry: Option<(u32, Instant)>,
    /// The journal was asked since the unlock.
    loaded: bool,
}

impl Import {
    fn active(&self) -> bool {
        self.kept.request.is_some()
    }

    fn set(&mut self, state: &str, reason: &str) {
        self.kept.state = state.into();
        self.kept.reason = reason.into();
    }

    fn stop(&mut self) {
        if let Some(m) = self.meter.take() {
            m.stop();
        }
    }

    /// Nothing of the old vault stays in memory.
    fn end(&mut self, state: &str) {
        self.set(state, "");
        self.kept.request = None;
        self.passphrase = None;
        self.old = None;
        self.retry = None;
    }
}

/// A segment that was sealed for the service.
#[derive(Clone, Serialize, Deserialize)]
struct Sent {
    object: String,
    length: u64,
    digest: String,
    plain: String,
}

/// The upload of one version, to go on with after a stop. The key is that of
/// the new version, sealed like every other line of the journal.
#[derive(Clone, Serialize, Deserialize)]
struct Part {
    operation: String,
    session: Option<String>,
    key: String,
    segments: BTreeMap<u64, Sent>,
}

/// By old version.
type Parts = BTreeMap<String, Part>;

/// One version to import.
#[derive(Clone)]
struct Todo {
    node: Id,
    version: VersionEntry,
    /// Not known of a version whose manifest does not open.
    size: u64,
}

/// The old vault, opened and verified.
struct Old {
    opened: Opened,
    /// Its folders, each after the one that holds it.
    folders: Vec<Id>,
    /// Its versions, oldest first.
    versions: Vec<Todo>,
    /// The time of each revision.
    times: HashMap<u64, u64>,
    /// The record of an earlier import into it.
    record: Option<Imported>,
}

impl Old {
    fn catalog(&self) -> &Catalog {
        &self.opened.catalog
    }

    fn path(&self, node: Id) -> String {
        self.catalog().display_path(node)
    }

    fn manifest(
        &self,
        v: &VersionEntry,
    ) -> Result<(&Manifest, ManifestSecret, Identity), ArchiveError> {
        let o = &self.opened;
        let m = o.archive.version_manifest(v, &o.history)?;
        let key = o.archive.version_key(m, &o.keyring)?;
        let secret = m.manifest.open_secret(&key)?;
        Ok((&m.manifest, secret, key))
    }

    fn problem(&self, t: &Todo, reason: String) -> Problem {
        let current = self.catalog().nodes[&t.node].current_version();
        Problem {
            version: t.version.version_id.hex(),
            path: self.path(t.node),
            revision: t.version.revision,
            current: current.is_some_and(|c| c.version_id == t.version.version_id),
            reason,
        }
    }

    /// When a version was committed, in the vault where it was written first.
    fn origin(&self, v: &VersionEntry) -> (u64, u64) {
        let id = v.version_id.hex();
        let before = self.record.as_ref();
        let before = before.and_then(|r| r.versions.values().find(|o| o.id == id));
        match before {
            Some(o) => (o.revision, o.at),
            None => (
                v.revision,
                self.times.get(&v.revision).copied().unwrap_or(0),
            ),
        }
    }
}

/// The plaintext of a version of the old vault, checked segment by segment.
struct Plain<'a> {
    archive: &'a Archive,
    manifest: &'a Manifest,
    secret: &'a ManifestSecret,
    key: &'a Identity,
    next: usize,
    rest: Zeroizing<Vec<u8>>,
}

impl Plain<'_> {
    /// The next bytes, `len` of them.
    fn take(&mut self, len: usize) -> Result<Zeroizing<Vec<u8>>, ArchiveError> {
        while self.rest.len() < len {
            let i = self.next;
            let (Some(segment), Some(secret)) =
                (self.manifest.segments.get(i), self.secret.segments.get(i))
            else {
                return Err(ArchiveError::invalid("the version ends early"));
            };
            let fetched = self.archive.fetch_segment(segment);
            let bytes = fetched.into_bytes(&segment.object_id)?;
            let plain = Archive::open_segment(&bytes, segment, secret, self.key)?;
            self.next += 1;
            if self.rest.is_empty() {
                self.rest = plain;
            } else {
                self.rest.extend_from_slice(&plain);
            }
        }
        if self.rest.len() == len {
            return Ok(std::mem::take(&mut self.rest));
        }
        let after = Zeroizing::new(self.rest.split_off(len));
        Ok(std::mem::replace(&mut self.rest, after))
    }
}

/// A version whose segments the service has.
struct Ready {
    todo: Todo,
    id: Id,
    session: Id,
    key: Identity,
    refs: Vec<SegmentRef>,
    secrets: Vec<SegmentSecret>,
    hashes: drive_client::SourceHashes,
    mtime_ns: i64,
}

/// What stays the same while versions are imported.
struct Work {
    old: Arc<Old>,
    record: Imported,
    /// Each new version with its place in the order of the old ones.
    order: HashMap<Id, usize>,
    remote: RemoteStore,
    meter: Arc<JobMeter>,
    parts: Mutex<Parts>,
    vault: Id,
    segment_bytes: usize,
    window_bytes: u64,
}

fn parsed(id: &str) -> Result<Id, Stop> {
    Id::parse_hex(id).map_err(|e| Stop::Failed(e.message))
}

impl Work {
    fn node(&self, old: Id) -> Option<Id> {
        let id = self.record.nodes.get(&old.hex())?;
        Id::parse_hex(id).ok()
    }

    fn version(&self, old: Id) -> Option<Id> {
        let o = self.record.versions.get(&old.hex())?;
        Id::parse_hex(&o.id).ok()
    }

    /// The new folder for what lies in an old one, when it is there.
    fn folder(&self, s: &Session, old: Id) -> Option<Id> {
        if Some(old) == self.old.catalog().root {
            return Some(s.state.root());
        }
        let id = self.node(old)?;
        let n = s.catalog.nodes.get(&id)?;
        (n.kind == NodeKind::Folder && !n.purged).then_some(id)
    }
}

/// The names in the folders of the new vault while operations are planned.
struct Taken<'a> {
    index: HashMap<Id, Vec<&'a drive_archive::catalog::Node>>,
    ours: HashSet<&'a str>,
    folders: HashMap<Id, Names>,
}

#[derive(Default)]
struct Names {
    exact: HashSet<Vec<u8>>,
    keys: HashSet<String>,
    /// The keys of names that did not come from the old vault.
    others: HashSet<String>,
}

impl<'a> Taken<'a> {
    fn new(s: &'a Session, record: &'a Imported) -> Self {
        Self {
            index: s.catalog.child_index(),
            ours: record.nodes.values().map(|v| &v[..]).collect(),
            folders: HashMap::new(),
        }
    }

    /// The name for an item of the old vault: its own, unless another item
    /// has it now or no client would accept it.
    fn name(&mut self, folder: Id, old: &[u8]) -> String {
        let (index, ours) = (&self.index, &self.ours);
        let have = self.folders.entry(folder).or_insert_with(|| {
            let mut names = Names::default();
            for n in index.get(&folder).into_iter().flatten() {
                if n.purged || n.trashed.is_some() {
                    continue;
                }
                let key = names::collision_key(&n.name_text());
                if !ours.contains(&n.id.hex()[..]) {
                    names.others.insert(key.clone());
                }
                names.keys.insert(key);
                names.exact.insert(n.name.clone());
            }
            names
        });
        let mut name = String::from_utf8_lossy(old).into_owned();
        if names::check(old).is_err() {
            name = name
                .chars()
                .map(|c| if c.is_control() || c == '/' { '_' } else { c })
                .collect();
            if names::check(name.as_bytes()).is_err() {
                name = "unnamed".into();
            }
        }
        let key = names::collision_key(&name);
        if have.exact.contains(name.as_bytes()) || have.others.contains(&key) {
            name = numbered(&name, &have.keys);
        }
        have.keys.insert(names::collision_key(&name));
        have.exact.insert(name.clone().into());
        name
    }
}

/// Reads the record of an earlier import from an old vault, if it has one.
fn old_record(o: &Opened) -> Option<Imported> {
    let node = o
        .catalog
        .nodes
        .values()
        .filter(|n| n.is_system() && n.kind == NodeKind::File && !n.purged)
        .filter(|n| n.name == IMPORTED_NAME.as_bytes() && n.trashed.is_none())
        .find(|n| {
            let at = o.history.at(n.current_since);
            at.is_some_and(|r| r.signer_caps & caps::MANAGE != 0)
        })?;
    let v = node.current_version()?;
    let m = o.archive.version_manifest(v, &o.history).ok()?;
    let key = o.archive.version_key(m, &o.keyring).ok()?;
    let secret = m.manifest.open_secret(&key).ok()?;
    let mut plain = Plain {
        archive: &o.archive,
        manifest: &m.manifest,
        secret: &secret,
        key: &key,
        next: 0,
        rest: Zeroizing::default(),
    };
    Imported::parse(&plain.take(secret.size as usize).ok()?)
}

/// Opens and verifies the old vault, and lists what comes from it.
fn read_old(r: &Request, passphrase: Option<SecretString>) -> Result<(Old, Value, Done), Stop> {
    // Once it began, storage that does not answer is no question.
    let refused = |f: &Findings| {
        let why = reasons(f).join("; ");
        match is_away(f) && r.began {
            true => Stop::Network(why),
            false => Stop::Blocked(why),
        }
    };
    let opened = r.place.open(passphrase, None, PATIENCE);
    let opened = opened.map_err(|e| match e {
        Closed::Kit(why) => Stop::Blocked(why),
        Closed::Vault(f) => refused(&f),
    })?;
    let forks = |k: &Finding| matches!(k, Finding::ConflictingHistories);
    if r.place.branch.is_none() && opened.findings.items.iter().any(|(k, _)| forks(k)) {
        return Err(refused(&opened.findings));
    }
    let times = opened
        .history
        .chain
        .iter()
        .map(|&i| &opened.history.nodes[i])
        .filter_map(|n| {
            let r = opened.archive.revisions.get(&n.digest)?;
            Some((n.number, r.revision.created_at))
        })
        .collect();
    let record = old_record(&opened);
    let mut old = Old {
        opened,
        folders: Vec::new(),
        versions: Vec::new(),
        times,
        record,
    };
    let c = &old.opened.catalog;
    let index = c.child_index();
    let (mut folders, mut versions, mut files, mut trash) = (Vec::new(), Vec::new(), 0, 0);
    let mut open: VecDeque<Id> = c.root.into_iter().collect();
    while let Some(id) = open.pop_front() {
        for n in index.get(&id).into_iter().flatten() {
            if n.purged || n.is_system() {
                continue;
            }
            if n.trashed.is_some() {
                trash += 1;
                continue;
            }
            if n.kind == NodeKind::Folder {
                folders.push(n.id);
                open.push_back(n.id);
                continue;
            }
            files += 1;
            for v in n.versions.iter().filter(|v| !v.purged) {
                versions.push(Todo {
                    node: n.id,
                    version: v.clone(),
                    size: old.manifest(v).map_or(0, |(_, s, _)| s.size),
                });
            }
        }
    }
    versions.sort_by_key(|t| (t.version.revision, t.node, t.version.version_id));
    let done = Done {
        versions: versions.len() as u64,
        bytes: versions.iter().map(|t| t.size).sum(),
        ..Done::default()
    };
    let holds = json!({
        "vault": old.opened.archive.bootstrap.vault_id.hex(), "revision": c.revision,
        "at": old.times.get(&c.revision), "freshness": old.opened.freshness,
        "folders": folders.len(), "files": files, "versions": done.versions,
        "bytes": done.bytes, "trashLeft": trash, "findings": reasons(&old.opened.findings),
    });
    (old.folders, old.versions) = (folders, versions);
    Ok((old, holds, done))
}

/// The operations that commit a group, and those of it that cannot go in any
/// more, each with the reason.
fn plan_group(w: &Work, s: &Session, group: &[&Ready]) -> (Vec<Operation>, Vec<(usize, String)>) {
    const GONE: &str = "it was deleted for good in the new vault while the import ran";
    let mut taken = Taken::new(s, &w.record);
    let (mut ops, mut out) = (Vec::new(), Vec::new());
    for (i, r) in group.iter().enumerate() {
        let old = &w.old.catalog().nodes[&r.todo.node];
        let Some(id) = w.node(old.id) else {
            out.push((i, "it is not in the record of the import".into()));
            continue;
        };
        let Some(n) = s.catalog.nodes.get(&id) else {
            let Some(parent) = w.folder(s, old.parent) else {
                out.push((i, GONE.into()));
                continue;
            };
            let mut op = Operation::new(OpKind::CreateFile, id);
            op.parent_id = Some(parent);
            op.name = Some(taken.name(parent, &old.name).into_bytes());
            op.mtime_ns = Some(r.mtime_ns);
            op.version_id = Some(r.id);
            ops.push(op);
            continue;
        };
        if n.versions.iter().any(|v| v.version_id == r.id) {
            // Its commit had no answer, and is in the history.
            out.push((i, String::new()));
            continue;
        }
        if n.purged || n.kind != NodeKind::File {
            out.push((i, GONE.into()));
            continue;
        }
        let mut op = Operation::new(OpKind::AddVersion, id);
        op.version_id = Some(r.id);
        ops.push(op);
        // Which one is to be current: that of the old vault, else the
        // newest. What a person did meanwhile stays.
        let wanted = old.current_version().and_then(|v| w.version(v.version_id));
        let best = |more: Option<Id>| {
            let here = n
                .versions
                .iter()
                .filter(|v| !v.purged)
                .map(|v| v.version_id);
            let ours = here.chain(more).filter(|v| w.order.contains_key(v));
            ours.max_by_key(|v| (Some(*v) == wanted, w.order[v]))
        };
        let now = n.current_version().map(|v| v.version_id);
        let next = match now {
            Some(_) if now != best(None) => now,
            _ => best(Some(r.id)),
        };
        if let Some(v) = n.versions.iter().find(|v| Some(v.version_id) == next) {
            let mut op = Operation::new(OpKind::RestoreVersion, id);
            op.version_id = Some(v.version_id);
            op.manifest_digest = Some(v.manifest_digest);
            ops.push(op);
        }
    }
    (ops, out)
}

impl Daemon {
    // -- The interface ---------------------------------------------------------

    /// Starts an import, or with `check` only looks at what the old vault
    /// holds. It needs no vault yet: it waits for the one that this computer
    /// makes next.
    pub fn import_start(
        &self,
        req: &Value,
        passphrase: Option<SecretString>,
    ) -> Result<Value, String> {
        if self.paths.keystore().exists() {
            self.read_keys(|_| Ok(()))?;
        }
        let (place, opened) = Place::of(req, passphrase.clone())?;
        self.not_itself(&opened.vault_id.hex())?;
        {
            let mut i = self.loaded_import();
            if i.active() {
                return Err(format!(
                    "an import is {} already; cancel it first to start another one",
                    i.kept.state
                ));
            }
            *i = Import {
                kept: Kept {
                    request: Some(Request {
                        place,
                        check: req["check"] == true,
                        began: false,
                    }),
                    ..Kept::default()
                },
                passphrase,
                loaded: i.loaded,
                ..Import::default()
            };
            i.set("reading", "");
            self.keep_import(&i)?;
        }
        self.wake();
        self.import_status(0)
    }

    fn not_itself(&self, old: &str) -> Result<(), String> {
        match self.vault_id().is_some_and(|v| v == old) {
            true => Err(
                "this kit belongs to the vault of this computer; there is nothing to \
                         import from it"
                    .into(),
            ),
            false => Ok(()),
        }
    }

    pub fn import_status(&self, problems_from: u64) -> Result<Value, String> {
        let i = self.loaded_import();
        if i.kept.state.is_empty() {
            return match self.import_state() {
                Value::Null => Err("nothing was imported on this computer".into()),
                state => Ok(json!({ "state": state })),
            };
        }
        let k = &i.kept;
        let from = (problems_from as usize).min(k.problems.len());
        let page = &k.problems[from..k.problems.len().min(from + PAGE)];
        Ok(json!({
            "state": k.state, "reason": k.reason, "active": i.active(),
            "kit": k.request.as_ref().map(|r| r.place.kit.display().to_string()),
            "kitProtected": k.request.as_ref().map(|r| r.place.protected),
            "sources": k.request.as_ref().map(|r| r.place.shown()),
            "holds": k.holds, "versions": k.done.versions, "versionsDone": k.done.versions_done,
            "bytes": k.done.bytes, "bytesDone": k.done.bytes_done,
            "bytesPerSecond": i.meter.as_ref().map(|m| m.speed()),
            "problemCount": k.problems.len(), "problems": page,
        }))
    }

    /// The state alone, also while this computer is locked.
    pub(crate) fn import_state(&self) -> Value {
        if let Ok(i) = self.import.try_lock() {
            if !i.kept.state.is_empty() {
                return json!(i.kept.state);
            }
        }
        match self.note("import")["active"] == true {
            true => json!("locked"),
            false => Value::Null,
        }
    }

    pub fn import_pause(&self) -> Result<Value, String> {
        {
            let mut i = self.active_import()?;
            i.stop();
            i.set("paused", "");
            self.keep_import(&i)?;
        }
        self.import_status(0)
    }

    /// Goes on after a pause, a look or a problem, with other sources when
    /// the request names some. The kit is opened again when nothing of it is
    /// in memory.
    pub fn import_resume(
        &self,
        req: &Value,
        passphrase: Option<SecretString>,
    ) -> Result<Value, String> {
        // A protected kit takes a second to open: not with the lock.
        let (mut place, known, opened) = {
            let i = self.active_import()?;
            let place = i.kept.request.as_ref().expect("active").place.clone();
            (place, i.passphrase.clone(), i.old.is_some())
        };
        let given = passphrase.or(known);
        let changed = place.change(req)?;
        if place.needs_keys() {
            return Err(NEEDS_KEYS.into());
        }
        if changed || !opened {
            read_kit(&place.kit, given.clone())?;
        }
        {
            let mut i = self.active_import()?;
            let r = i.kept.request.as_mut().expect("active");
            r.place = place;
            r.check = false;
            i.passphrase = given;
            i.retry = None;
            if changed {
                i.stop();
                i.old = None;
            }
            if i.meter.is_none() {
                i.set("reading", "");
            }
            self.keep_import(&i)?;
        }
        self.wake();
        self.import_status(0)
    }

    /// Gives the import up. What is in the new vault stays there.
    pub fn import_cancel(&self) -> Result<Value, String> {
        {
            let mut i = self.active_import()?;
            i.stop();
            i.end("canceled");
            self.keep_import(&i)?;
        }
        self.drop_parts();
        self.wake();
        self.import_status(0)
    }

    fn active_import(&self) -> Result<MutexGuard<'_, Import>, String> {
        if self.paths.keystore().exists() {
            self.read_keys(|_| Ok(()))?;
        }
        let i = self.loaded_import();
        match i.active() {
            true => Ok(i),
            false => Err("no import is going on".into()),
        }
    }

    /// Adds the original times to a list of versions.
    pub(crate) fn mark_imported(&self, answer: &mut Value) {
        let Ok(s) = self.last() else { return };
        // Nobody waits for the storage with the lock in hand.
        let mut labels = std::mem::take(&mut *self.imported.lock().expect("imported"));
        labels.mark(&s, answer);
        let mut place = self.imported.lock().expect("imported");
        if !self.is_locked() {
            *place = labels;
        }
    }

    // -- What the journal keeps --------------------------------------------------

    /// The import, read from the journal after an unlock or a start, or from
    /// its file when it began before there was a vault here.
    fn loaded_import(&self) -> MutexGuard<'_, Import> {
        let mut i = self.import.lock().expect("import");
        if i.loaded || i.active() {
            return i;
        }
        let file = self.paths.old_vault("import");
        let early = std::fs::read(&file).ok();
        let early = early.and_then(|b| serde_json::from_slice::<Kept>(&b).ok());
        let kept = match early {
            Some(kept) => kept,
            None => {
                let Ok(key) = self.read_keys(|k| k.journal_key()) else {
                    return i;
                };
                i.loaded = true;
                match self.unsealed::<Kept>("import", &key) {
                    Some(kept) => kept,
                    None => return i,
                }
            }
        };
        i.kept = kept;
        if let Some(r) = &i.kept.request {
            // What the old vault holds is known only after a new read.
            let again = i.kept.state == "checked" && i.kept.holds.is_null();
            let stands = matches!(&i.kept.state[..], "paused" | "checked" | "blocked");
            if again || !stands {
                let (state, why) = r.place.after_restart();
                i.set(state, why);
            }
        }
        i
    }

    /// Keeps an import that began before this computer had a vault, and with
    /// it a key for the journal.
    pub(crate) fn adopt_import(&self) -> Result<(), String> {
        let mut i = self.loaded_import();
        if i.active() {
            self.keep_import(&i)?;
        }
        i.loaded = true;
        Ok(())
    }

    fn unsealed<T: serde::de::DeserializeOwned>(&self, note: &str, key: &Identity) -> Option<T> {
        let note = self.note(note);
        let sealed = drive_protocol::b64::decode(note["sealed"].as_str()?).ok()?;
        Journal::unseal(key, &sealed).ok()
    }

    fn keep(&self, note: &str, what: &impl Serialize, active: bool) -> Result<(), String> {
        let key = self.read_keys(|k| k.journal_key())?;
        let sealed = drive_protocol::b64::encode(&Journal::seal(&key, what));
        self.set_note(note, &json!({ "active": active, "sealed": sealed }))
    }

    /// Before there is a vault, no key seals the journal: a private file
    /// keeps the request without any secret and without what was read.
    fn keep_import(&self, i: &Import) -> Result<(), String> {
        let file = self.paths.old_vault("import");
        if self.paths.keystore().exists() {
            self.keep("import", &i.kept, i.active())?;
            let _ = std::fs::remove_file(file);
            return Ok(());
        }
        let Some(r) = &i.kept.request else {
            let _ = std::fs::remove_file(file);
            return Ok(());
        };
        let bare = Kept {
            state: i.kept.state.clone(),
            request: Some(Request {
                place: r.place.without_keys(),
                ..r.clone()
            }),
            ..Kept::default()
        };
        write_private(&file, &serde_json::to_vec(&bare).expect("an import"))
    }

    fn keep_parts(&self, parts: &Parts) -> Result<(), Stop> {
        self.keep("import-parts", parts, false).map_err(|e| {
            if self.is_locked() {
                Stop::Interrupted
            } else {
                Stop::Blocked(e)
            }
        })
    }

    /// Lets the service forget the uploads that go on no more.
    fn drop_parts(&self) {
        let Ok(key) = self.read_keys(|k| k.journal_key()) else {
            return;
        };
        let parts: Parts = self.unsealed("import-parts", &key).unwrap_or_default();
        for p in parts.values() {
            self.fence_part(p);
        }
        let _ = self.set_note("import-parts", &Value::Null);
    }

    fn fence_part(&self, p: &Part) {
        let session = p.session.as_ref().and_then(|s| Id::parse_hex(s).ok());
        if let (Some(session), Ok(operation)) = (session, Id::parse_hex(&p.operation)) {
            let _ = self.journal().add_fence(session, operation);
        }
    }

    /// A lock takes everything of the old vault out of memory. Without a
    /// vault on this computer there is nothing to lock.
    pub(crate) fn evict_import(&self) {
        *self.imported.lock().expect("imported") = Default::default();
        if self.paths.keystore().exists() {
            let mut i = self.import.lock().expect("import");
            i.stop();
            *i = Import::default();
        }
    }

    // -- The work ----------------------------------------------------------------

    /// Lets the import go on when it can, beside the scheduler.
    pub(crate) fn import_due(self: &Arc<Self>) {
        let vault = self.paths.keystore().exists();
        if vault && self.is_locked() {
            return;
        }
        let meter = {
            let mut i = self.loaded_import();
            let due = match &i.kept.state[..] {
                "reading" | "importing" => true,
                "waitingForVault" => vault && self.last().is_ok(),
                "waitingForNetwork" => i.retry.is_none_or(|(_, at)| at <= Instant::now()),
                _ => false,
            };
            if !due || !i.active() || i.meter.is_some() {
                return;
            }
            let meter = JobMeter::new(self.line());
            i.meter = Some(meter.clone());
            meter
        };
        let mine = meter.clone();
        let began = self.beside("import", move |me| {
            // Also after a panic the import counts as standing still.
            struct Ended(Arc<Daemon>, Arc<JobMeter>);
            impl Drop for Ended {
                fn drop(&mut self) {
                    if let Ok(mut i) = self.0.import.lock() {
                        if i.meter.as_ref().is_some_and(|m| Arc::ptr_eq(m, &self.1)) {
                            i.meter = None;
                        }
                    }
                    self.0.wake();
                }
            }
            let ended = Ended(me.clone(), mine);
            let r = me.run_import(&ended.1);
            me.import_ended(&ended.1, r);
            crate::hooks::linger();
        });
        // An earlier thread may still be on its way out.
        if !began {
            let mut i = self.import.lock().expect("import");
            if i.meter.as_ref().is_some_and(|m| Arc::ptr_eq(m, &meter)) {
                i.meter = None;
            }
        }
    }

    /// Changes the import, unless somebody else did so since this thread
    /// began.
    fn import_with<T>(
        &self,
        meter: &Arc<JobMeter>,
        f: impl FnOnce(&mut Import) -> T,
    ) -> Result<T, Stop> {
        let mut i = self.import.lock().expect("import");
        match &i.meter {
            Some(m) if Arc::ptr_eq(m, meter) && !meter.stopped() => Ok(f(&mut i)),
            _ => Err(Stop::Interrupted),
        }
    }

    fn import_ended(&self, meter: &Arc<JobMeter>, r: Result<&'static str, Stop>) {
        let renewed = matches!(r, Err(Stop::SignedOut)) && self.renew_refused();
        let _ = self.import_with(meter, |i| {
            let tries = i.retry.map_or(0, |(n, _)| n);
            let wait = |i: &mut Import, why: &str| {
                i.set("waitingForNetwork", why);
                let mut at = Instant::now();
                if !renewed || tries > 0 {
                    at += Self::backoff().delay(tries, None);
                }
                i.retry = Some((tries + 1, at));
            };
            match r {
                Ok("complete") => i.end("complete"),
                Ok(state) => i.set(state, ""),
                Err(Stop::Interrupted) => {}
                Err(Stop::Network(why)) => wait(i, &why),
                Err(Stop::SignedOut) if renewed => wait(i, "a new account session"),
                Err(Stop::SignedOut) => wait(i, "the account session ended; sign in again"),
                Err(Stop::Blocked(why) | Stop::Failed(why)) => {
                    let state = match why == KIT_PROTECTED {
                        true => "needsPassphrase",
                        false => "blocked",
                    };
                    i.set(state, &why);
                }
            }
            // As for a restore, nothing is at work once the state says so.
            i.meter = None;
            if let Err(e) = self.keep_import(i) {
                eprintln!("the state of the import was not saved: {e}");
            }
        });
    }

    /// The state in which it ends, or why it stopped.
    fn run_import(&self, meter: &Arc<JobMeter>) -> Result<&'static str, Stop> {
        let (request, passphrase, old) = self.import_with(meter, |i| {
            let r = i.kept.request.clone().ok_or(Stop::Interrupted);
            (r, i.passphrase.clone(), i.old.clone())
        })?;
        let request = request?;
        let old = match old {
            Some(old) => old,
            None => {
                let (old, holds, done) = read_old(&request, passphrase)?;
                let old = Arc::new(old);
                self.import_with(meter, |i| {
                    i.old = Some(old.clone());
                    i.kept.holds = holds;
                    i.kept.done = done;
                })?;
                old
            }
        };
        if request.check {
            return Ok("checked");
        }
        if !self.paths.keystore().exists() {
            return Ok("waitingForVault");
        }
        let vault = old.opened.archive.bootstrap.vault_id;
        self.not_itself(&vault.hex()).map_err(Stop::Blocked)?;
        self.import_with(meter, |i| i.set("importing", ""))?;
        let s = self.fresh()?;
        if s.keys.owner.is_none() || !has_caps(&s, caps::MANAGE) {
            return Err(Stop::Blocked(
                "only a device with full access of the new vault can import into it".into(),
            ));
        }
        let remote = self.metered_remote(meter.clone()).map_err(Stop::Network)?;
        // The outcome of a commit that the service still saves comes first.
        if !remote.head(s.state.vault())?.pending.is_empty() {
            return Err(Stop::Network(SAVING.into()));
        }
        let record = self.record_for(&s, &old)?;
        self.import_with(meter, |i| {
            if let Some(r) = i.kept.request.as_mut() {
                r.began = true;
            }
            self.keep_import(i)
        })?
        .map_err(Stop::Blocked)?;
        self.fault("import-after-record");
        let order = old
            .versions
            .iter()
            .enumerate()
            .filter_map(|(n, t)| {
                let o = record.versions.get(&t.version.version_id.hex())?;
                Some((Id::parse_hex(&o.id).ok()?, n))
            })
            .collect();
        let parts = self
            .read_keys(|k| k.journal_key())
            .ok()
            .and_then(|key| self.unsealed("import-parts", &key));
        let w = Work {
            old,
            record,
            order,
            remote,
            meter: meter.clone(),
            parts: Mutex::new(parts.unwrap_or_default()),
            vault: s.state.vault(),
            segment_bytes: s.segment_bytes,
            window_bytes: s.window_bytes,
        };
        drop(s);
        self.import_folders(&w)?;
        self.import_versions(&w)?;
        self.drop_parts();
        Ok("complete")
    }

    /// The record of this import in the new vault, with an identifier for
    /// everything that comes. Without one the vault must be empty.
    fn record_for(&self, s: &Session, old: &Old) -> Result<Imported, Stop> {
        let from = imported::record_id(s);
        let vault = old.opened.archive.bootstrap.vault_id;
        let mut record =
            match imported::read(s)? {
                Some(r) if r.vault == vault.hex() => r,
                Some(_) => return Err(Stop::Blocked(
                    "this vault holds the import of another vault; create a new vault for this one"
                        .into(),
                )),
                None => {
                    let top = s.catalog.children(s.state.root());
                    let used = |n: &&&drive_archive::catalog::Node| {
                        !n.purged && !n.is_system() && n.trashed.is_none()
                    };
                    if top.iter().any(|n| used(&n)) {
                        return Err(Stop::Blocked(
                            "the vault is not empty; an import goes into a new vault".into(),
                        ));
                    }
                    Imported::new(vault, drive_client::system_clock())
                }
            };
        let before = (record.nodes.len(), record.versions.len());
        let nodes = old.folders.iter().copied();
        for id in nodes.chain(old.versions.iter().map(|t| t.node)) {
            let new = || Id::random().hex();
            record.nodes.entry(id.hex()).or_insert_with(new);
        }
        for t in &old.versions {
            let id = t.version.version_id.hex();
            record.versions.entry(id).or_insert_with(|| {
                let (revision, at) = old.origin(&t.version);
                Origin {
                    id: Id::random().hex(),
                    revision,
                    at,
                }
            });
        }
        if before != (record.nodes.len(), record.versions.len()) {
            self.changing(|s| imported::write(s, &record, from))?;
        }
        Ok(record)
    }

    fn import_folders(&self, w: &Work) -> Result<(), Stop> {
        loop {
            if w.meter.stopped() {
                return Err(Stop::Interrupted);
            }
            let mut made = 0;
            self.changing(|s| {
                commit_all(s, &[], |s| {
                    let mut taken = Taken::new(s, &w.record);
                    let mut ops: Vec<Operation> = Vec::new();
                    let mut coming = HashSet::new();
                    for old in &w.old.folders {
                        let old = &w.old.catalog().nodes[old];
                        let Some(id) = w.node(old.id) else { continue };
                        if s.catalog.nodes.contains_key(&id) {
                            continue;
                        }
                        let new = w.node(old.parent).filter(|p| coming.contains(p));
                        // Below a folder that was deleted for good nothing
                        // comes again.
                        let Some(parent) = new.or_else(|| w.folder(s, old.parent)) else {
                            continue;
                        };
                        let mut op = Operation::new(OpKind::CreateFolder, id);
                        op.parent_id = Some(parent);
                        op.name = Some(taken.name(parent, &old.name).into_bytes());
                        op.mtime_ns = old.mtime_ns;
                        ops.push(op);
                        coming.insert(id);
                        if ops.len() == FOLDERS {
                            break;
                        }
                    }
                    made = ops.len();
                    Ok(ops)
                })
            })?;
            if made < FOLDERS {
                self.fault("import-after-folders");
                return Ok(());
            }
        }
    }

    fn import_versions(&self, w: &Work) -> Result<(), Stop> {
        let s = self.fresh()?;
        let have: HashSet<Id> = s
            .catalog
            .nodes
            .values()
            .flat_map(|n| n.versions.iter().map(|v| v.version_id))
            .collect();
        drop(s);
        let left_out: HashSet<String> = self.import_with(&w.meter, |i| {
            let list = i.kept.problems.iter();
            list.map(|p| p.version.clone()).collect()
        })?;
        let mut todo: VecDeque<&Todo> = w
            .old
            .versions
            .iter()
            .filter(|t| {
                let id = t.version.version_id;
                !left_out.contains(&id.hex()) && w.version(id).is_some_and(|n| !have.contains(&n))
            })
            .collect();
        loop {
            // Those that are done, also what a person sees after a restart.
            self.import_with(&w.meter, |i| {
                let left = (todo.len() + i.kept.problems.len()) as u64;
                i.kept.done.versions_done = i.kept.done.versions.saturating_sub(left);
                let bytes: u64 = todo.iter().map(|t| t.size).sum();
                i.kept.done.bytes_done = i.kept.done.bytes.saturating_sub(bytes);
            })?;
            let (mut group, mut files, mut bytes) = (Vec::new(), HashSet::new(), 0);
            while let Some(t) = todo.front() {
                // Two versions of a file never share a revision: a person
                // names a version by it.
                if group.len() == GROUP || bytes >= GROUP_BYTES || !files.insert(t.node) {
                    break;
                }
                bytes += t.size;
                group.push(*t);
                todo.pop_front();
            }
            if group.is_empty() {
                return Ok(());
            }
            let ready = self.stage_group(w, &group)?;
            self.commit_group(w, ready)?;
            let mut parts = w.parts.lock().expect("parts");
            for t in &group {
                parts.remove(&t.version.version_id.hex());
            }
            self.keep_parts(&parts)?;
            drop(parts);
            self.import_with(&w.meter, |i| {
                i.retry = None;
                self.keep_import(i)
            })?
            .map_err(Stop::Blocked)?;
        }
    }

    /// Notes a version that does not come, and lets the service forget it.
    fn leave_out(&self, w: &Work, t: &Todo, why: String) -> Result<(), Stop> {
        let id = t.version.version_id.hex();
        if let Some(p) = w.parts.lock().expect("parts").remove(&id) {
            self.fence_part(&p);
        }
        let problem = w.old.problem(t, why);
        self.import_with(&w.meter, |i| i.kept.problems.push(problem))
    }

    fn stage_group(&self, w: &Work, group: &[&Todo]) -> Result<Vec<Ready>, Stop> {
        let next = AtomicUsize::new(0);
        let ready: Mutex<Vec<(usize, Ready)>> = Mutex::default();
        let stop: Mutex<Option<Stop>> = Mutex::default();
        std::thread::scope(|scope| {
            for _ in 0..WORKERS.min(group.len()) {
                scope.spawn(|| loop {
                    if w.meter.stopped() || stop.lock().expect("stop").is_some() {
                        return;
                    }
                    let n = next.fetch_add(1, Ordering::SeqCst);
                    let Some(t) = group.get(n) else { return };
                    let r = match self.stage_old(w, t) {
                        Ok(Ok(r)) => {
                            ready.lock().expect("ready").push((n, r));
                            Ok(())
                        }
                        Ok(Err(why)) => self.leave_out(w, t, why),
                        Err(e) => Err(e),
                    };
                    if let Err(e) = r {
                        stop.lock().expect("stop").get_or_insert(e);
                        return;
                    }
                });
            }
        });
        if w.meter.stopped() {
            return Err(Stop::Interrupted);
        }
        if let Some(e) = stop.into_inner().expect("stop") {
            return Err(e);
        }
        let mut ready = ready.into_inner().expect("ready");
        ready.sort_by_key(|(n, _)| *n);
        Ok(ready.into_iter().map(|(_, r)| r).collect())
    }

    /// Sends the content of one old version. The inner error is a problem of
    /// that version, which is left out.
    fn stage_old(&self, w: &Work, t: &Todo) -> Result<Result<Ready, String>, Stop> {
        // Storage that does not answer says nothing about the version.
        let of = |e: ArchiveError| match e.kind {
            ErrorKind::Access => Err(Stop::Network(format!("the old storage: {}", e.message))),
            _ => Ok(Err(e.message)),
        };
        let (manifest, secret, old_key) = match w.old.manifest(&t.version) {
            Ok(m) => m,
            Err(e) => return of(e),
        };
        let name = t.version.version_id.hex();
        let id = w
            .version(t.version.version_id)
            .ok_or(Stop::Failed("no identifier for a version".into()))?;
        let lens = plain_lengths(secret.size, w.segment_bytes as u64);
        let bound = |l: &u64| drive_archive::model::segment_object_bound(*l);
        let bounds: Vec<u64> = lens.iter().map(bound).collect();
        let fresh = || Part {
            operation: Id::random().hex(),
            session: None,
            key: Identity::generate().secret().expose_secret().to_string(),
            segments: BTreeMap::new(),
        };
        let mut part = {
            let mut parts = w.parts.lock().expect("parts");
            parts.entry(name.clone()).or_insert_with(fresh).clone()
        };
        let keep = |part: &Part| {
            let mut parts = w.parts.lock().expect("parts");
            parts.insert(name.clone(), part.clone());
            self.keep_parts(&parts)
        };
        let wanted = self.last().ok().map_or_else(Vec::new, |s| {
            let nodes = &w.old.catalog().nodes;
            let folder = nodes.get(&t.node).map(|n| n.parent);
            let folder = folder.and_then(|f| w.folder(&s, f));
            let folder = folder.unwrap_or_else(|| s.state.root());
            drive_client::placement::of(&s, folder).0
        });
        let session = loop {
            // The operation is in the journal first, so that no session of
            // the service is ever forgotten.
            keep(&part)?;
            let operation = parsed(&part.operation)?;
            let info = w
                .remote
                .start_upload_at(w.vault, operation, &bounds, &wanted)?;
            if info.state == "open" {
                part.session = Some(info.session_id.clone());
                break parsed(&info.session_id)?;
            }
            part = fresh();
        };
        keep(&part)?;
        let key = Identity::parse(&part.key).map_err(|e| Stop::Failed(e.message))?;
        let receipts = match part.segments.is_empty() {
            true => Vec::new(),
            false => w.remote.receipts(session)?,
        };
        let mut plain = Plain {
            archive: &w.old.opened.archive,
            manifest,
            secret: &secret,
            key: &old_key,
            next: 0,
            rest: Zeroizing::default(),
        };
        let mut hasher = SourceHasher::new(w.window_bytes);
        let line = self.line();
        let (mut refs, mut secrets) = (Vec::new(), Vec::new());
        for (n, len) in lens.iter().enumerate() {
            let n = n as u64;
            let stopped = || w.meter.stopped();
            let Some(_slot) = line.slot(LINE, true, *len, &stopped) else {
                return Err(Stop::Interrupted);
            };
            let bytes = match plain.take(*len as usize) {
                Ok(b) => b,
                Err(e) => return of(e),
            };
            hasher.update(&bytes);
            let digest = Digest::of(&bytes);
            let confirmed = part.segments.get(&n).filter(|sent| {
                let mut all = receipts.iter();
                sent.plain == digest.hex()
                    && all.any(|r| r.segment_index == n && r.object_id == sent.object)
            });
            let sent = match confirmed {
                Some(sent) => sent.clone(),
                None => {
                    let sealed = seal_segment(&key, &bytes);
                    let r = &sealed.reference;
                    let sent = Sent {
                        object: r.object_id.hex(),
                        length: r.ciphertext_length,
                        digest: r.ciphertext_digest.hex(),
                        plain: digest.hex(),
                    };
                    part.segments.insert(n, sent.clone());
                    // For a single segment the note costs more than it saves.
                    if lens.len() > 1 {
                        keep(&part)?;
                    }
                    let attempt = Id::random();
                    w.remote
                        .put_segment(session, n, attempt, r.object_id, &sealed.object)?;
                    self.count_receipt();
                    sent
                }
            };
            refs.push(SegmentRef {
                object_id: parsed(&sent.object)?,
                ciphertext_length: sent.length,
                ciphertext_digest: Digest::parse_hex(&sent.digest)?,
            });
            secrets.push(SegmentSecret {
                plaintext_length: *len,
                plaintext_digest: digest,
            });
            self.import_with(&w.meter, |i| i.kept.done.bytes_done += len)?;
        }
        let hashes = hasher.finish();
        if hashes.file_digest != secret.file_digest {
            return Ok(Err("the whole file does not match its digest".into()));
        }
        Ok(Ok(Ready {
            todo: t.clone(),
            id,
            session,
            key,
            refs,
            secrets,
            hashes,
            mtime_ns: secret.mtime_ns,
        }))
    }

    /// Signs the manifests of a group and commits it as one revision.
    fn commit_group(&self, w: &Work, ready: Vec<Ready>) -> Result<(), Stop> {
        let mut group: Vec<&Ready> = ready.iter().collect();
        let mut attempt = 0;
        while !group.is_empty() {
            // The keys of today, on the head of today.
            let s = self.fresh()?;
            let out = plan_group(w, &s, &group).1;
            if !out.is_empty() {
                for (n, why) in out.into_iter().rev() {
                    let r = group.remove(n);
                    if !why.is_empty() {
                        self.leave_out(w, &r.todo, why)?;
                    }
                }
                continue;
            }
            let mut staged = Vec::new();
            for r in &group {
                let (bytes, digest) = s.build_manifest(
                    &r.key,
                    r.id,
                    r.refs.clone(),
                    r.secrets.clone(),
                    drive_client::SourceHashes {
                        size: r.hashes.size,
                        file_digest: r.hashes.file_digest,
                        window_hashes: r.hashes.window_hashes.clone(),
                    },
                    r.mtime_ns,
                    &w.old.catalog().nodes[&r.todo.node].name_text(),
                )?;
                w.remote.put_manifest(r.session, &bytes)?;
                staged.push(StagedVersion {
                    version_id: r.id,
                    manifest_digest: digest,
                    keys: s.key_mark(),
                });
            }
            drop(s);
            if w.meter.stopped() {
                return Err(Stop::Interrupted);
            }
            self.fault("import-before-commit");
            let done = self.changing(|s| {
                commit_all(s, &staged, |s| {
                    let (mut ops, out) = plan_group(w, s, &group);
                    if !out.is_empty() {
                        return Err(ArchiveError::invalid(AGAIN));
                    }
                    for op in &mut ops {
                        let made = staged.iter().find(|v| Some(v.version_id) == op.version_id);
                        if let Some(v) = made {
                            op.manifest_digest = Some(v.manifest_digest);
                        }
                    }
                    Ok(ops)
                })
            });
            match done {
                Ok(_) => {
                    self.fault("import-after-commit");
                    return Ok(());
                }
                Err(e) if drive_client::store::is_pending(&e) => {
                    return Err(Stop::Network(SAVING.into()))
                }
                Err(e) => {
                    let again = [AGAIN, "staleKeys", "staleHead"];
                    if attempt == 5 || !again.iter().any(|a| e.message.contains(a)) {
                        return Err(e.into());
                    }
                    attempt += 1;
                }
            }
        }
        Ok(())
    }
}
