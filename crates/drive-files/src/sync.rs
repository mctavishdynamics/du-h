//! Keeps a local folder and a folder of the vault the same. One pass looks at
//! both sides, compares them with what they last agreed on, and carries the
//! differences. It decides only from states, so a pass that was cut off
//! anywhere is simply followed by the next one. `FolderSync` in the
//! specification owns the rules.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_archive::catalog::{Node, NodeKind};
use drive_archive::model::{OpKind, Operation};
use drive_archive::names::{self, collision_key};
use drive_archive::{ArchiveError, Id};
use drive_client::{view, Session};
use serde::{Deserialize, Serialize};

pub mod base;
pub mod ignore;
pub mod local;
pub mod runner;

use base::{Base, Entry, Sent};
use ignore::Ignore;
use local::{join, split, Local, Root, Scan, Stat, BESIDE};

use crate::reader::Reader;
use crate::vault::{Carried, On, Upload, Vault};

/// More deleted files than this within an hour are a question.
pub const MANY: usize = 100;
/// So are this many, when they are more than a quarter of all.
pub const SOME: usize = 10;
const HOUR: u64 = 3600;
/// How long a file rests before it is sent.
const REST: u64 = 3000;
/// The pause after a transfer that failed.
const AGAIN: Duration = Duration::from_secs(60);
/// Operations in one signed revision.
const BATCH: usize = 200;
/// Names in a report.
const SHOWN: usize = 50;
const CHUNK: u64 = 4 << 20;

/// One synchronization, as the person made it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conf {
    pub id: String,
    pub root: PathBuf,
    /// The folder of the vault.
    pub folder: String,
    #[serde(default)]
    pub ignore: Vec<String>,
    #[serde(default)]
    pub paused: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Note {
    pub path: String,
    pub why: String,
}

/// A question about many deletions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Question {
    /// Names exactly these files, for the answer.
    pub id: String,
    /// Files that are missing here and would go to the trash of the vault.
    pub in_vault: usize,
    /// Files that the vault does not have and that would go to the trash here.
    pub here: usize,
    pub names: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    /// `synced`, `working`, `asks`, `away` or `stopped`.
    pub state: String,
    pub reason: Option<String>,
    /// The files that both sides agree on.
    pub files: usize,
    /// Uploads that are on their way.
    pub sending: usize,
    pub notes: Vec<Note>,
    pub more_notes: usize,
    pub question: Option<Question>,
}

/// Why a pass ended early.
#[derive(Debug, PartialEq, Eq)]
pub enum Halt {
    /// Nothing is done until the person or the world changes something.
    Stopped(String),
    /// The next pass can go on.
    Later(String),
    /// A test asked for a crash here.
    Crash,
}

type Pass<T> = Result<T, Halt>;

impl From<String> for Halt {
    fn from(why: String) -> Self {
        Self::Stopped(why)
    }
}

/// One entry of the vault below the folder.
struct Remote {
    parent: Id,
    name: String,
    dir: bool,
    version: Option<Id>,
}

/// Both sides and the last agreed state, as one pass sees them.
struct Look {
    s: Arc<Session>,
    root: Root,
    folder: Id,
    scan: Scan,
    base: HashMap<Id, Entry>,
    remote: HashMap<Id, Remote>,
    /// The entries of the vault with those above first.
    order: Vec<Id>,
    /// By folder and collision key. The vault has at most one of each.
    names: HashMap<(Id, String), Id>,
    /// Entries of the vault that this pass leaves alone.
    hidden: HashSet<Id>,
    /// Where agreed entries are on this computer now, and the reverse.
    place: HashMap<Id, String>,
    at: HashMap<String, Id>,
    /// Paths whose upload is on its way.
    busy: HashSet<String>,
}

impl Look {
    fn agreed(&mut self, id: Id, path: &str, e: Entry) {
        self.place.insert(id, path.into());
        self.at.insert(path.into(), id);
        self.base.insert(id, e);
    }

    fn remote_moved(&self, id: Id) -> bool {
        let (r, e) = (&self.remote[&id], &self.base[&id]);
        r.parent.hex() != e.parent || r.name != e.name
    }

    fn remote_changed(&self, id: Id) -> bool {
        self.remote[&id].version.map(|v| v.hex()) != self.base[&id].version
    }

    fn local_moved(&self, id: Id) -> bool {
        let e = &self.base[&id];
        let (above, name) = split(&self.place[&id]);
        name != e.name || self.at.get(above).map(|p| p.hex()).as_ref() != Some(&e.parent)
    }

    /// Where the vault wants an entry to be on this computer.
    fn home(&self, id: Id) -> Option<String> {
        let r = self.remote.get(&id)?;
        Some(join(self.place.get(&r.parent)?, &r.name))
    }

    /// The place that the first missing folder above an entry needs here.
    fn waits_for(&self, id: Id) -> Option<String> {
        let mut up = self.remote.get(&id)?.parent;
        loop {
            if let Some(home) = self.home(up) {
                return (!self.place.contains_key(&up)).then_some(home);
            }
            up = self.remote.get(&up)?.parent;
        }
    }

    /// Whether an entry that is not at its place may still be there, behind
    /// something that this program does not look into.
    fn covered(&self, id: Id) -> bool {
        let Some(e) = self.base.get(&id) else {
            return false;
        };
        if self.scan.ignored.contains(&e.stat.identity()) {
            return true;
        }
        let Ok(parent) = Id::parse_hex(&e.parent) else {
            return true;
        };
        match self.place.get(&parent) {
            Some(p) => self.scan.covered.contains(&join(p, &e.name)),
            None => self.covered(parent),
        }
    }

    fn local_children<'a>(&'a self, path: &str) -> impl Iterator<Item = &'a String> + 'a {
        let from = format!("{path}/");
        let below = self.scan.items.range(from.clone()..);
        let below = below.map(|(p, _)| p).take_while({
            let from = from.clone();
            move |p| p.starts_with(&from)
        });
        below.filter(move |p| !p[from.len()..].contains('/'))
    }
}

pub struct Engine {
    vault: Arc<dyn Vault>,
    conf: Conf,
    base: Base,
    reader: Arc<Reader>,
    ignore: Ignore,
    trash: Option<PathBuf>,
    rest: Duration,
    stop: Arc<AtomicBool>,
    /// The state of a file, and since when it is that.
    seen: HashMap<String, (Stat, Instant)>,
    /// Digests of files that differ from the agreed state.
    digests: HashMap<String, (Stat, [u8; 32])>,
    missing: HashMap<Id, Instant>,
    failed: HashMap<String, Instant>,
    /// The entries that the present question is about.
    asked: HashSet<Id>,
    /// Something is not rested yet, so that another pass is due soon.
    waits: bool,
    pub report: Report,
    #[doc(hidden)]
    pub waited_at: u32,
    /// For tests: the pass ends like a crash before this many more steps.
    pub crash_in: Option<u32>,
}

fn io_note(e: io::Error) -> String {
    e.to_string()
}

fn now_ns() -> i64 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    t.map_or(0, |d| d.as_nanos() as i64)
}

fn hexed(d: &[u8; 32]) -> String {
    drive_archive::Digest(*d).hex()
}

fn time_of(ns: i64) -> std::time::SystemTime {
    let length = Duration::from_nanos(ns.unsigned_abs());
    match ns < 0 {
        true => std::time::UNIX_EPOCH - length,
        false => std::time::UNIX_EPOCH + length,
    }
}

/// Why no folder can be kept the same on this system, if none can. On macOS
/// the code never ran on a real computer; whoever tries it says so.
pub fn missing_here() -> Option<String> {
    if cfg!(any(target_os = "linux", windows)) {
        return None;
    }
    if cfg!(target_os = "macos") {
        let tried = std::env::var_os("DRIVE_UNTRIED_SYNC").is_some_and(|v| v == "1");
        return (!tried).then(|| {
            "folder synchronization was never tried on a real Mac, so it is off. Upload and download the folder instead"
                .into()
        });
    }
    Some(format!(
        "folder synchronization does not exist on {} yet. Upload and download the folder instead",
        drive_system::NAME
    ))
}

fn head_of(s: &Session) -> (u64, String) {
    let (number, digest) = s.head();
    (number, digest.hex())
}

/// What the marker and the file system must say of the folder.
fn identity(root: &Root) -> io::Result<(u64, i64, String)> {
    let (stat, fs) = root.identity()?;
    Ok((stat.ino, stat.born_ns, fs))
}

/// The database of a synchronization in the folder of the vault.
pub fn database(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("sync-{id}.sqlite"))
}

/// Marks the folder and forgets what was agreed: the next pass merges both
/// sides and deletes nothing.
pub fn join_folder(vault: &dyn Vault, conf: &Conf, dir: &Path) -> Result<(), String> {
    let key = vault.key().map_err(|e| e.message)?;
    let path = database(dir, &conf.id);
    let base = match Base::open(&path, &key) {
        Ok(b) => b,
        Err(_) => {
            forget(dir, &conf.id);
            Base::open(&path, &key)?
        }
    };
    let said = |e: io::Error| format!("{}: {e}", conf.root.display());
    let root = Root::open(&conf.root).map_err(said)?;
    base.clear()?;
    root.mark(&conf.id).map_err(said)?;
    base.note("root", &identity(&root).map_err(said)?)
}

/// Removes what was agreed, and the marker when it is the one of this
/// synchronization. No other file changes.
pub fn leave(conf: &Conf, dir: &Path) {
    if let Ok(root) = Root::open(&conf.root) {
        if root.marker().as_ref() == Some(&conf.id) {
            let _ = std::fs::remove_file(conf.root.join(local::MARKER));
            let _ = std::fs::remove_dir(conf.root.join(BESIDE));
        }
    }
    forget(dir, &conf.id);
}

fn forget(dir: &Path, id: &str) {
    let path = database(dir, id).display().to_string();
    for end in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{path}{end}"));
    }
}

impl Engine {
    pub fn open(
        vault: Arc<dyn Vault>,
        conf: Conf,
        dir: &Path,
        trash: Option<PathBuf>,
        stop: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let key = vault.key().map_err(|e| e.message)?;
        Ok(Self {
            base: Base::open(&database(dir, &conf.id), &key)?,
            ignore: Ignore::new(&conf.ignore),
            vault,
            conf,
            reader: Arc::default(),
            trash,
            rest: crate::test_ms("DRIVE_TEST_SYNC_REST_MS", REST),
            stop,
            seen: HashMap::new(),
            digests: HashMap::new(),
            missing: HashMap::new(),
            failed: HashMap::new(),
            asked: HashSet::new(),
            waits: false,
            report: Report::default(),
            waited_at: 0,
            crash_in: None,
        })
    }

    pub fn set_rest(&mut self, rest: Duration) {
        self.rest = rest;
    }

    /// Passes until nothing is left to carry. True when another run is due
    /// soon, because something rests or is on its way.
    pub fn run(&mut self) -> Result<bool, Halt> {
        let mut end = Ok(true);
        for _ in 0..100 {
            self.report = Report::default();
            self.waits = false;
            end = self.pass();
            if end != Ok(true) {
                break;
            }
        }
        let r = &mut self.report;
        r.more_notes = r.notes.len().saturating_sub(SHOWN);
        r.notes.truncate(SHOWN);
        let (state, reason) = match &end {
            Err(Halt::Stopped(why)) => ("stopped", Some(why.clone())),
            Err(Halt::Later(why)) => ("away", Some(why.clone())),
            Err(Halt::Crash) => return Err(Halt::Crash),
            Ok(_) if r.question.is_some() => ("asks", None),
            Ok(more) if *more || self.waits || r.sending > 0 => ("working", None),
            Ok(_) => ("synced", None),
        };
        (r.state, r.reason) = (state.into(), reason);
        end.map(|more| more || self.waits || self.report.sending > 0)
    }

    /// The person lets the deletions of the present question happen.
    pub fn approve(&mut self) -> Result<usize, String> {
        let mut all: HashSet<String> = self.base.fact("approved")?.unwrap_or_default();
        all.extend(self.asked.iter().map(Id::hex));
        self.base.note("approved", &all)?;
        Ok(std::mem::take(&mut self.asked).len())
    }

    /// The person wants what is missing back, on the side that lost it.
    pub fn keep(&mut self) -> Result<usize, String> {
        let ids: Vec<Id> = std::mem::take(&mut self.asked).into_iter().collect();
        self.base.forget(&ids)?;
        Ok(ids.len())
    }

    fn step(&mut self) -> Pass<()> {
        if self.stop.load(Ordering::SeqCst) {
            return Err(Halt::Later("it was paused".into()));
        }
        match &mut self.crash_in {
            Some(0) => Err(Halt::Crash),
            Some(n) => {
                *n -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Another pass is due soon. The line helps when a test never ends.
    #[track_caller]
    fn wait(&mut self) {
        self.waits = true;
        self.waited_at = std::panic::Location::caller().line();
    }

    fn note(&mut self, path: &str, why: impl Into<String>) {
        let note = Note {
            path: path.into(),
            why: why.into(),
        };
        if !self.report.notes.contains(&note) {
            self.report.notes.push(note);
        }
    }

    /// Opens the folder and makes sure that it is the one that was agreed on.
    fn root(&self) -> Pass<Root> {
        let gone = |why: &str| {
            Halt::Stopped(format!(
                "{} {why}. Nothing is deleted or copied. It goes on when the folder is back; if this is meant to be the folder now, rejoin it",
                self.conf.root.display()
            ))
        };
        let root = Root::open(&self.conf.root).map_err(|_| gone("is not there"))?;
        let known: Option<(u64, i64, String)> = self.base.fact("root")?;
        if root.marker().as_ref() != Some(&self.conf.id) {
            return Err(gone(
                "has no marker of this synchronization, as if a disk were not mounted",
            ));
        }
        match (identity(&root), known) {
            (Ok(now), Some(known)) if now == known => Ok(root),
            _ => Err(gone("is another folder than before")),
        }
    }

    /// A history that does not continue the one seen last decides nothing.
    fn history(&self, s: &Session) -> Pass<()> {
        let Some((number, digest)) = self.base.fact::<(u64, String)>("head")? else {
            return Ok(());
        };
        let other = match s.history.at(number) {
            Some(n) => n.digest.hex() != digest,
            // Older than the snapshot that the history starts from.
            None => s.head().0 < number,
        };
        if other {
            return Err(Halt::Stopped(format!(
                "the vault shows an older or another history than revision {number}, which this folder saw. Nothing is changed here"
            )));
        }
        Ok(())
    }

    fn change(
        &mut self,
        mut ops: impl FnMut(&Session) -> crate::vault::Result<Vec<Operation>>,
    ) -> Pass<Result<(), String>> {
        self.step()?;
        let mut head = None;
        let done = self.vault.change(&mut |s| {
            view::commit_all(s, &[], |s| ops(s))?;
            head = Some(head_of(s));
            Ok(())
        });
        self.step()?;
        if let Some(h) = head {
            self.base.note("head", &h)?;
        }
        match done {
            Ok(()) => Ok(Ok(())),
            Err(_) if !self.vault.online() => {
                Err(Halt::Later("the service is not reachable".into()))
            }
            Err(e) => Ok(Err(e.message)),
        }
    }

    /// One comparison. True when it changed something, so that another one is
    /// due at once.
    fn pass(&mut self) -> Pass<bool> {
        self.step()?;
        let root = self.root()?;
        self.leftovers(&root)?;
        let s = self.vault.session().map_err(|e| Halt::Later(e.message))?;
        if !self.vault.online() {
            return Err(Halt::Later("the service is not reachable".into()));
        }
        self.history(&s)?;
        let folder = Id::parse_hex(&self.conf.folder).map_err(|e| e.message)?;
        let there = s.catalog.node(folder).is_some_and(|n| {
            n.kind == NodeKind::Folder && !n.purged && !s.catalog.in_trash(folder)
        });
        if !there {
            return Err(Halt::Stopped(
                "the folder of the vault is gone or in the trash. The files here stay".into(),
            ));
        }
        self.base.note("head", &head_of(&s))?;
        let mut look = self.look(s, root, folder)?;
        self.transfers(&mut look)?;
        self.find(&mut look);

        let mut acted = self.meet(&mut look)?;
        acted |= self.settle(&mut look)?;
        if acted {
            return Ok(true);
        }
        if self.shape(&mut look)? {
            return Ok(true);
        }
        if self.contents(&mut look)? {
            return Ok(true);
        }
        let deleted = self.deletions(&mut look)?;
        let files = look.base.values().filter(|e| !e.dir).count();
        self.report.files = files;
        let live: HashSet<&String> = look.scan.items.keys().collect();
        self.seen.retain(|p, _| live.contains(p));
        self.digests.retain(|p, _| live.contains(p));
        Ok(deleted)
    }

    /// What a crash left beside. A part of a download goes. A file that may
    /// have been in the folder goes to the trash.
    fn leftovers(&mut self, root: &Root) -> Pass<()> {
        for name in root.parts() {
            let path = join(BESIDE, &name);
            let done = match name.starts_with("part-") {
                true => root.drop_part(&name),
                false => root.discard(&path, self.trash.as_deref()),
            };
            if let Err(e) = done {
                self.note(&path, io_note(e));
            }
        }
        Ok(())
    }

    fn look(&mut self, s: Arc<Session>, root: Root, folder: Id) -> Pass<Look> {
        let scan = root
            .scan("", &self.ignore)
            .map_err(|e| Halt::Later(format!("{}: {e}", self.conf.root.display())))?;
        for (path, why) in &scan.notes {
            self.note(path, why.clone());
        }
        let tells_case = root.tells_case();
        let mut look = Look {
            root,
            folder,
            scan,
            base: self.base.entries()?,
            remote: HashMap::new(),
            order: Vec::new(),
            names: HashMap::new(),
            hidden: HashSet::new(),
            place: HashMap::from([(folder, String::new())]),
            at: HashMap::from([(String::new(), folder)]),
            busy: HashSet::new(),
            s: s.clone(),
        };
        let below = s.catalog.child_index();
        let mut todo = std::collections::VecDeque::from([(folder, String::new())]);
        while let Some((id, path)) = todo.pop_front() {
            let mut children = below.get(&id).cloned().unwrap_or_default();
            children.sort_by_key(|n| n.id);
            for n in children {
                if n.trashed.is_some() || n.purged {
                    continue;
                }
                let (name, shown) = (n.name_text(), join(&path, &n.name_text()));
                let mut why = match n.name_problem() {
                    Some(_) => Some("its name cannot be used on this computer"),
                    None if Root::name_problem(&name).is_some() => Root::name_problem(&name),
                    None if name.len() > 255 => Some("its name is too long for this computer"),
                    None => None,
                };
                let key = (id, collision_key(&name));
                if why.is_none() && !tells_case && look.names.contains_key(&key) {
                    why = Some("this disk cannot tell its name from another one");
                }
                if n.is_system() || why.is_some() || self.ignore.covers(&shown) {
                    look.hidden.insert(n.id);
                    if let Some(why) = why {
                        self.note(&shown, why);
                    }
                    continue;
                }
                let dir = n.kind == NodeKind::Folder;
                look.names.insert(key, n.id);
                look.order.push(n.id);
                let r = Remote {
                    parent: id,
                    name,
                    dir,
                    version: n.current_version().map(|v| v.version_id),
                };
                look.remote.insert(n.id, r);
                if dir {
                    todo.push_back((n.id, shown));
                }
            }
        }
        // What is below something hidden is there, but not in sight.
        let out_of_sight = look.base.keys().filter(|id| {
            !look.remote.contains_key(id)
                && s.catalog.node(**id).is_some_and(|n| !n.purged)
                && !s.catalog.in_trash(**id)
                && s.catalog.is_ancestor_or_self(folder, **id)
        });
        let more: Vec<Id> = out_of_sight.copied().collect();
        look.hidden.extend(more);
        Ok(look)
    }

    /// Asks after the uploads that are on their way.
    fn transfers(&mut self, look: &mut Look) -> Pass<()> {
        for (tag, x) in self.base.sent()? {
            let now = look.scan.items.get(&x.path).map(|l| l.stat);
            let same = now == Some(x.stat);
            // The vault is not any more what the upload was made for.
            let stale = match &x.over {
                Some((id, version)) => {
                    let r = Id::parse_hex(id).ok().and_then(|id| look.remote.get(&id));
                    r.and_then(|r| r.version).map(|v| v.hex()).as_ref() != Some(version)
                }
                None => {
                    let parent = Id::parse_hex(&x.parent).unwrap_or(look.folder);
                    let key = (parent, collision_key(split(&x.path).1));
                    look.names.contains_key(&key)
                        || !(parent == look.folder || look.remote.contains_key(&parent))
                }
            };
            let end = match self.vault.carried(&tag) {
                None => true,
                Some(Carried::Done(v)) => match self.landed(look, &x, v)? {
                    true => true,
                    false => {
                        look.busy.insert(x.path.clone());
                        self.wait();
                        false
                    }
                },
                Some(Carried::Moving) if same => {
                    self.report.sending += 1;
                    false
                }
                Some(Carried::Waiting(why)) if same && !why.contains("source changed") => {
                    self.note(&x.path, why);
                    false
                }
                Some(Carried::Moving | Carried::Waiting(_)) => {
                    let ended = self.vault.cancel(&tag).is_ok();
                    self.waits |= !ended;
                    ended
                }
                Some(Carried::Canceled) if same && !stale => {
                    self.note(
                        &x.path,
                        "its upload was canceled; it is sent when the file changes",
                    );
                    false
                }
                // What was in its way may have gone with a newer revision.
                Some(Carried::Failed(why)) if same && !stale && look.s.head().0 == x.head => {
                    let since = *self.failed.entry(tag.clone()).or_insert_with(Instant::now);
                    self.note(&x.path, why);
                    self.wait();
                    since.elapsed() > AGAIN
                }
                Some(Carried::Canceled | Carried::Failed(_)) => true,
            };
            if end {
                self.failed.remove(&tag);
                self.base.arrived(&tag)?;
            } else {
                look.busy.insert(x.path.clone());
            }
        }
        Ok(())
    }

    /// The vault has an upload: from now on both sides agree on it, whatever
    /// happened to them since. False while this history lacks the version.
    fn landed(&mut self, look: &mut Look, x: &Sent, version: Id) -> Pass<bool> {
        let s = look.s.clone();
        let over = x.over.as_ref().and_then(|o| Id::parse_hex(&o.0).ok());
        let holds = |id: &Id| {
            let n = s.catalog.node(*id)?;
            n.versions.iter().find(|v| v.version_id == version).cloned()
        };
        let found = match over {
            Some(id) => holds(&id).map(|v| (id, v)),
            None => s
                .catalog
                .nodes
                .keys()
                .find_map(|id| holds(id).map(|v| (*id, v))),
        };
        let Some((id, v)) = found else {
            return Ok(false);
        };
        let facts = self
            .reader
            .whole(&s, &v)
            .map_err(|e| Halt::Later(e.message))?;
        let (parent, name) = match look.base.get(&id) {
            Some(e) => (e.parent.clone(), e.name.clone()),
            None => (x.parent.clone(), split(&x.path).1.to_string()),
        };
        let e = Entry {
            parent,
            name,
            dir: false,
            version: Some(version.hex()),
            digest: Some(hexed(&facts.digest)),
            stat: x.stat,
        };
        self.step()?;
        self.base.agree(id, &e)?;
        look.base.insert(id, e);
        self.step()?;
        Ok(true)
    }

    /// Finds the agreed entries on this computer: by their place, and where
    /// that is empty by their identity.
    fn find(&mut self, look: &mut Look) {
        let mut below: HashMap<Id, Vec<Id>> = HashMap::new();
        for (id, e) in &look.base {
            if let Ok(p) = Id::parse_hex(&e.parent) {
                below.entry(p).or_default().push(*id);
            }
        }
        let by_place = |look: &mut Look, from: Id| {
            let mut todo = vec![from];
            while let Some(id) = todo.pop() {
                let Some(path) = look.place.get(&id).cloned() else {
                    continue;
                };
                // While names are exchanged, two entries have the same agreed
                // place for a moment. It belongs to the one that is there.
                let mut children = below.get(&id).cloned().unwrap_or_default();
                children.sort_by_key(|c| {
                    let e = &look.base[c];
                    let there = look.scan.items.get(&join(&path, &e.name));
                    (there.is_none_or(|l| l.stat.ino != e.stat.ino), *c)
                });
                for child in &children {
                    let e = &look.base[child];
                    let p = join(&path, &e.name);
                    let fits = look.scan.items.get(&p).is_some_and(|l| l.dir == e.dir);
                    if fits && !look.place.contains_key(child) && !look.at.contains_key(&p) {
                        look.place.insert(*child, p.clone());
                        look.at.insert(p, *child);
                        todo.push(*child);
                    }
                }
            }
        };
        by_place(look, look.folder);
        let mut by_ino: HashMap<u64, Vec<String>> = HashMap::new();
        for (p, l) in &look.scan.items {
            by_ino.entry(l.stat.ino).or_default().push(p.clone());
        }
        // Those above first, so that a moved folder takes its files along.
        let mut lost: Vec<(usize, Id)> = Vec::new();
        for id in look.base.keys().filter(|id| !look.place.contains_key(id)) {
            let mut depth = 0;
            let mut up = look.base.get(id);
            while let Some(e) = up.filter(|_| depth < 1000) {
                depth += 1;
                up = Id::parse_hex(&e.parent)
                    .ok()
                    .and_then(|p| look.base.get(&p));
            }
            lost.push((depth, *id));
        }
        lost.sort();
        for (_, id) in lost {
            if look.place.contains_key(&id) {
                continue;
            }
            let e = &look.base[&id];
            let proves = |p: &&String| {
                let l = &look.scan.items[*p];
                if l.dir != e.dir || look.at.contains_key(*p) || l.stat.born_ns != e.stat.born_ns {
                    return false;
                }
                if l.stat.born_ns != 0 {
                    return true;
                }
                // An inode number alone may have been given out again.
                match e.dir {
                    false => l.stat.same_contents(&e.stat),
                    true => below.get(&id).into_iter().flatten().any(|c| {
                        let c = &look.base[c];
                        let now = look.scan.items.get(&join(p, &c.name));
                        now.is_some_and(|l| l.stat.ino == c.stat.ino)
                    }),
                }
            };
            let found = by_ino.get(&e.stat.ino).into_iter().flatten().find(proves);
            if let Some(p) = found.cloned() {
                look.place.insert(id, p.clone());
                look.at.insert(p, id);
                by_place(look, id);
            }
        }
    }

    /// Whether the file is what it was for the time of rest.
    fn rested(&mut self, path: &str, stat: &Stat) -> bool {
        let now = Instant::now();
        let seen = self.seen.entry(path.into()).or_insert((*stat, now));
        if seen.0 != *stat {
            *seen = (*stat, now);
        }
        let age = now_ns().saturating_sub(stat.mtime_ns.max(stat.ctime_ns));
        let done = seen.1.elapsed() >= self.rest || age >= self.rest.as_nanos() as i64;
        self.waits |= !done;
        done
    }

    /// The digest of a file that rests, or nothing while it does not.
    fn digest(&mut self, look: &Look, path: &str) -> Pass<Option<[u8; 32]>> {
        let stat = look.scan.items[path].stat;
        if let Some((s, d)) = self.digests.get(path) {
            if *s == stat {
                return Ok(Some(*d));
            }
        }
        if !self.rested(path, &stat) {
            return Ok(None);
        }
        self.step()?;
        match look.root.digest(path) {
            Ok(Some((d, now))) if now == stat => {
                self.digests.insert(path.into(), (stat, d));
                Ok(Some(d))
            }
            Ok(_) => {
                self.wait();
                Ok(None)
            }
            Err(e) => {
                self.note(path, io_note(e));
                Ok(None)
            }
        }
    }

    /// Whether the local copy differs from the agreed one. Nothing while that
    /// cannot be said.
    fn local_changed(&mut self, look: &mut Look, id: Id) -> Pass<Option<bool>> {
        let path = look.place[&id].clone();
        let stat = look.scan.items[&path].stat;
        let e = &look.base[&id];
        if e.dir || e.stat == stat {
            return Ok(Some(false));
        }
        let Some(d) = self.digest(look, &path)? else {
            return Ok(None);
        };
        let e = look.base.get_mut(&id).expect("an agreed entry");
        if e.digest.as_ref() != Some(&hexed(&d)) {
            return Ok(Some(true));
        }
        e.stat = stat;
        self.base.agree(id, e)?;
        Ok(Some(false))
    }

    fn remote_digest(&mut self, look: &Look, id: Id) -> Pass<Option<[u8; 32]>> {
        let v = look.s.catalog.node(id).and_then(|n| n.current_version());
        let Some(v) = v else { return Ok(None) };
        match self.reader.whole(&look.s, v) {
            Ok(f) => Ok(Some(f.digest)),
            Err(e) => {
                let path = look.home(id).unwrap_or_default();
                self.note(&path, e.message);
                Ok(None)
            }
        }
    }

    /// Entries that both sides have and that were never agreed on. True when
    /// a local name changed.
    fn meet(&mut self, look: &mut Look) -> Pass<bool> {
        let mut renamed: Vec<String> = Vec::new();
        let paths: Vec<String> = look.scan.items.keys().cloned().collect();
        for path in paths {
            let below = |p: &String| path.starts_with(&format!("{p}/"));
            if look.at.contains_key(&path) || look.busy.contains(&path) || renamed.iter().any(below)
            {
                continue;
            }
            let (above, name) = split(&path);
            let Some(&parent) = look.at.get(above) else {
                continue;
            };
            let there = look.names.get(&(parent, collision_key(name))).copied();
            let Some(id) =
                there.filter(|id| look.remote[id].name == name && !look.base.contains_key(id))
            else {
                continue;
            };
            let l = look.scan.items[&path];
            let digest = match (l.dir, look.remote[&id].dir) {
                (true, true) => None,
                (false, false) => {
                    let (Some(here), Some(there)) =
                        (self.digest(look, &path)?, self.remote_digest(look, id)?)
                    else {
                        // Neither is known, so nothing covers the other.
                        look.busy.insert(path.clone());
                        continue;
                    };
                    if here != there {
                        self.aside(look, &path, None)?;
                        renamed.push(path);
                        continue;
                    }
                    Some(hexed(&here))
                }
                _ => {
                    self.aside(look, &path, None)?;
                    renamed.push(path);
                    continue;
                }
            };
            self.agree(look, id, &path, l.stat, digest)?;
        }
        Ok(!renamed.is_empty())
    }

    /// Both sides are the same here, as the vault has it now.
    fn agree(
        &mut self,
        look: &mut Look,
        id: Id,
        path: &str,
        stat: Stat,
        digest: Option<String>,
    ) -> Pass<()> {
        let r = &look.remote[&id];
        let e = Entry {
            parent: r.parent.hex(),
            name: r.name.clone(),
            dir: r.dir,
            version: r.version.map(|v| v.hex()),
            digest,
            stat,
        };
        self.step()?;
        self.base.agree(id, &e)?;
        look.agreed(id, path, e);
        Ok(())
    }

    /// Gives a local entry a conflict name. It is not the agreed one any
    /// more, which is forgotten first: found by its identity, it would pass
    /// for a rename.
    fn aside(&mut self, look: &mut Look, path: &str, agreed: Option<Id>) -> Pass<()> {
        if let Some(id) = agreed {
            self.step()?;
            self.base.forget(&[id])?;
            look.base.remove(&id);
        }
        let to = self.beside(look, path);
        self.step()?;
        if let Err(e) = look.root.rename(path, &to) {
            self.note(path, io_note(e));
            self.wait();
        }
        self.step()
    }

    fn beside(&self, look: &Look, path: &str) -> String {
        let (above, name) = split(path);
        let parent = look.at.get(above);
        let mut taken: HashSet<String> = match above {
            "" => look
                .scan
                .items
                .keys()
                .filter(|p| !p.contains('/'))
                .map(|p| collision_key(p))
                .collect(),
            _ => look
                .local_children(above)
                .map(|p| collision_key(split(p).1))
                .collect(),
        };
        let of_vault = look.names.keys().filter(|k| Some(&k.0) == parent);
        taken.extend(of_vault.map(|k| k.1.clone()));
        join(above, &look.s.name_beside(name, &taken))
    }

    /// Forgets the agreement on entries that are gone on both sides, and on
    /// those whose change wins over a deletion: they come back as new ones.
    fn settle(&mut self, look: &mut Look) -> Pass<bool> {
        let ids: Vec<Id> = look.base.keys().copied().collect();
        let (mut both, mut back) = (Vec::new(), Vec::new());
        let mut kept: HashMap<Id, bool> = HashMap::new();
        for id in ids {
            if look.hidden.contains(&id) {
                continue;
            }
            match (look.place.contains_key(&id), look.remote.contains_key(&id)) {
                (true, true) => {}
                (false, _) if look.scan.blind || look.covered(id) => {}
                (false, false) => both.push(id),
                (false, true) if remote_stays(look, id, &mut kept) => back.push(id),
                (false, true) => {}
                (true, false) => {
                    if self.local_stays(look, id)? == Some(true) {
                        back.push(id);
                    }
                }
            }
        }
        if both.is_empty() && back.is_empty() {
            return Ok(false);
        }
        self.step()?;
        let all: Vec<Id> = both.iter().chain(&back).copied().collect();
        self.base.forget(&all)?;
        for id in &all {
            look.base.remove(id);
        }
        self.step()?;
        Ok(!back.is_empty())
    }

    /// Whether something here changed since the vault lost its side.
    fn local_stays(&mut self, look: &mut Look, id: Id) -> Pass<Option<bool>> {
        if !look.base[&id].dir {
            let busy = look.busy.contains(&look.place[&id]);
            return if busy {
                Ok(None)
            } else {
                self.local_changed(look, id)
            };
        }
        let path = look.place[&id].clone();
        let inside = format!("{path}/");
        if look.scan.covered.iter().any(|c| c.starts_with(&inside)) {
            return Ok(Some(true));
        }
        let children: Vec<String> = look.local_children(&path).cloned().collect();
        let mut unsure = false;
        for c in children {
            match look.at.get(&c).copied() {
                None => return Ok(Some(true)),
                Some(c) if look.remote.contains_key(&c) || look.hidden.contains(&c) => {
                    return Ok(Some(true))
                }
                Some(c) => match self.local_stays(look, c)? {
                    Some(true) => return Ok(Some(true)),
                    Some(false) => {}
                    None => unsure = true,
                },
            }
        }
        Ok((!unsure).then_some(false))
    }

    /// Whether the vault can take an entry with this name here.
    fn name_fits(&mut self, look: &Look, parent: Id, path: &str, own: Option<Id>) -> bool {
        let name = split(path).1;
        if names::check(name.as_bytes()).is_err() {
            self.note(path, "the vault does not take this name");
            return false;
        }
        match look.names.get(&(parent, collision_key(name))) {
            Some(id) if Some(*id) != own => {
                if look.remote[id].name != name {
                    let why = "its name looks like another one in the vault; give it another name";
                    self.note(path, why);
                } else {
                    // Until the other one is gone or has moved.
                    self.wait();
                }
                false
            }
            _ => true,
        }
    }

    /// Folders, moves and renames. True when something changed.
    fn shape(&mut self, look: &mut Look) -> Pass<bool> {
        let mut acted = self.folders_there(look)?;
        acted |= self.folders_here(look)?;
        if acted {
            return Ok(true);
        }
        let mut stuck_here = Vec::new();
        if self.moves_there(look, &mut stuck_here)? {
            return Ok(true);
        }
        let mut stuck_there = Vec::new();
        if self.moves_here(look, &mut stuck_there)? {
            return Ok(true);
        }
        self.untangle(look, stuck_here, stuck_there)
    }

    /// New local folders go into the vault.
    fn folders_there(&mut self, look: &mut Look) -> Pass<bool> {
        let mut new: Vec<(Id, Id, String)> = Vec::new();
        let mut ids: HashMap<String, Id> = HashMap::new();
        let mut used: HashSet<(Id, String)> = HashSet::new();
        let dirs = look
            .scan
            .items
            .iter()
            .filter(|(p, l)| l.dir && !look.at.contains_key(*p));
        let dirs: Vec<String> = dirs.map(|(p, _)| p.clone()).collect();
        for path in dirs {
            let (above, name) = split(&path);
            let Some(parent) = look.at.get(above).or(ids.get(above)).copied() else {
                continue;
            };
            if !self.name_fits(look, parent, &path, None) {
                continue;
            }
            if !used.insert((parent, collision_key(name))) {
                self.note(
                    &path,
                    "its name looks like another one here; give it another name",
                );
                continue;
            }
            // The parent of a folder in this batch is not in the vault yet.
            if look
                .at
                .get(above)
                .is_some_and(|p| *p != look.folder && !look.remote.contains_key(p))
            {
                continue;
            }
            let id = Id::random();
            ids.insert(path.clone(), id);
            new.push((id, parent, path));
        }
        let mut acted = false;
        for batch in new.chunks(BATCH) {
            let done = self.change(|s| {
                let mut ops = Vec::new();
                for (id, parent, path) in batch {
                    let name = split(path).1;
                    if !batch.iter().any(|b| b.0 == *parent) {
                        view::destination(s, *parent)?;
                    }
                    s.check_name(*parent, name.as_bytes(), None, &[])?;
                    let mut op = Operation::new(OpKind::CreateFolder, *id);
                    op.parent_id = Some(*parent);
                    op.name = Some(name.as_bytes().to_vec());
                    op.mtime_ns = Some(now_ns());
                    ops.push(op);
                }
                Ok(ops)
            })?;
            if let Err(why) = done {
                self.note(&batch[0].2, why);
                self.wait();
                break;
            }
            for (id, parent, path) in batch {
                let e = Entry {
                    parent: parent.hex(),
                    name: split(path).1.into(),
                    dir: true,
                    version: None,
                    digest: None,
                    stat: look.scan.items[path].stat,
                };
                self.base.agree(*id, &e)?;
            }
            acted = true;
        }
        Ok(acted)
    }

    /// New folders of the vault are made here.
    fn folders_here(&mut self, look: &mut Look) -> Pass<bool> {
        let mut acted = false;
        for id in look.order.clone() {
            if !look.remote[&id].dir || look.base.contains_key(&id) {
                continue;
            }
            let Some(path) = look.home(id) else { continue };
            if look.scan.items.contains_key(&path) || look.scan.covered.contains(&path) {
                continue;
            }
            self.step()?;
            let made = look.root.mkdir(&path).and_then(|()| look.root.look(&path));
            match made {
                Ok(Some(l)) => {
                    look.scan.items.insert(path.clone(), l);
                    self.agree(look, id, &path, l.stat, None)?;
                    acted = true;
                }
                Ok(None) => self.wait(),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => self.wait(),
                Err(e) => self.note(&path, io_note(e)),
            }
        }
        Ok(acted)
    }

    /// Moves of this computer go into the vault.
    fn moves_there(&mut self, look: &mut Look, stuck: &mut Vec<Id>) -> Pass<bool> {
        let mut moves: Vec<(Id, Id, String)> = Vec::new();
        for id in look.order.clone() {
            if !look.base.contains_key(&id) || !look.place.contains_key(&id) {
                continue;
            }
            if look.remote_moved(id) || !look.local_moved(id) {
                continue;
            }
            let path = look.place[&id].clone();
            let Some(parent) = look.at.get(split(&path).0).copied() else {
                continue; // Its new folder has no place in the vault.
            };
            if parent != look.folder && !look.remote.contains_key(&parent) {
                continue;
            }
            let inside = look.s.catalog.is_ancestor_or_self(id, parent);
            if inside || !self.name_fits(look, parent, &path, Some(id)) {
                stuck.push(id);
                continue;
            }
            moves.push((id, parent, path));
        }
        // One operation that does not fit refuses its whole batch, so what
        // fails together is tried one by one.
        let (mut acted, mut alone) = (false, Vec::new());
        for batch in moves.chunks(BATCH) {
            match self.move_there(look, batch)? {
                Ok(()) => acted = true,
                Err(_) => alone.extend_from_slice(batch),
            }
        }
        for one in &alone {
            match self.move_there(look, std::slice::from_ref(one))? {
                Ok(()) => acted = true,
                Err(why) => {
                    self.note(&one.2, why);
                    self.wait();
                }
            }
        }
        Ok(acted)
    }

    fn move_there(&mut self, look: &Look, batch: &[(Id, Id, String)]) -> Pass<Result<(), String>> {
        let done = self.change(|s| {
            let mut ops = Vec::new();
            for (id, parent, path) in batch {
                let e = &look.base[id];
                let there = s.catalog.node(*id).filter(|n| {
                    !s.catalog.in_trash(*id)
                        && n.parent.hex() == e.parent
                        && n.name == e.name.as_bytes()
                });
                let Some(n) = there else {
                    return Err(ArchiveError::invalid("it moved in the vault too"));
                };
                let name = split(path).1;
                view::destination(s, *parent)?;
                s.check_name(*parent, name.as_bytes(), Some(*id), &[])?;
                ops.extend(moved(s, n, *parent, name));
            }
            Ok(ops)
        })?;
        if done.is_ok() {
            for (id, parent, path) in batch {
                let mut e = look.base[id].clone();
                (e.parent, e.name) = (parent.hex(), split(path).1.into());
                self.base.agree(*id, &e)?;
            }
        }
        Ok(done)
    }

    /// Moves of the vault are done here.
    fn moves_here(&mut self, look: &mut Look, stuck: &mut Vec<Id>) -> Pass<bool> {
        let mut acted = false;
        for id in look.order.clone() {
            if !look.base.contains_key(&id)
                || !look.place.contains_key(&id)
                || !look.remote_moved(id)
            {
                continue;
            }
            let from = look.place[&id].clone();
            let Some(to) = look.home(id) else {
                // It can be what stands in the way of its own new folder.
                if look.waits_for(id).as_ref() == Some(&from) {
                    stuck.push(id);
                }
                continue;
            };
            let r = &look.remote[&id];
            if from != to {
                if look.at.contains_key(&to) || to.starts_with(&format!("{from}/")) {
                    stuck.push(id);
                    continue;
                }
                if look.scan.covered.contains(&to) {
                    continue;
                }
                if look.scan.items.contains_key(&to) {
                    self.aside(look, &to, None)?;
                    return Ok(true);
                }
                let (parent, name) = (r.parent.hex(), r.name.clone());
                self.step()?;
                if let Err(e) = look.root.rename(&from, &to) {
                    self.note(&from, io_note(e));
                    self.wait();
                    continue;
                }
                self.step()?;
                let mut e = look.base[&id].clone();
                (e.parent, e.name) = (parent, name);
                self.base.agree(id, &e)?;
                if e.dir {
                    return Ok(true); // Every path below it is another one now.
                }
                acted = true;
                continue;
            }
            let mut e = look.base[&id].clone();
            (e.parent, e.name) = (r.parent.hex(), r.name.clone());
            self.base.agree(id, &e)?;
            look.base.insert(id, e);
            acted = true;
        }
        Ok(acted)
    }

    /// Nothing else can move: entries wait for each other's places.
    fn untangle(&mut self, look: &mut Look, here: Vec<Id>, there: Vec<Id>) -> Pass<bool> {
        for id in here {
            let path = look.place[&id].clone();
            let home = look.home(id);
            let parent = look.at.get(split(&path).0).copied();
            let inside = parent.is_some_and(|p| look.s.catalog.is_ancestor_or_self(id, p));
            let to = match (inside, home) {
                (true, None) => continue,
                // Both sides put folders into each other: the vault holds.
                (true, Some(h)) if !look.scan.items.contains_key(&h) => h,
                (true, Some(h)) => self.beside(look, &h),
                // The vault has another entry with this name.
                (false, _) => {
                    let key = parent.map(|p| (p, collision_key(split(&path).1)));
                    let taken = key.and_then(|k| look.names.get(&k));
                    // A name that only looks alike is for the person.
                    if taken.is_none_or(|t| look.remote[t].name != split(&path).1) {
                        continue;
                    }
                    self.beside(look, &path)
                }
            };
            return self.shifted(look, &path, &to);
        }
        for id in there {
            // Without a place for its folder it waits for itself.
            let waits = look.home(id).and_then(|h| look.at.get(&h).copied());
            let moves = |x: Id| {
                look.remote.contains_key(&x) && look.base.contains_key(&x) && look.remote_moved(x)
            };
            if waits.is_none_or(moves) {
                let path = look.place[&id].clone();
                let part = Id::random().hex();
                let to = format!("{} (moving {})", cut(&path), &part[..8]);
                return self.shifted(look, &path, &to);
            }
        }
        self.make_way(look)
    }

    /// A new folder here has the name that the vault still gives to an entry
    /// that moved, perhaps into that same folder. The entry gets another name
    /// there for a moment.
    fn make_way(&mut self, look: &mut Look) -> Pass<bool> {
        let in_the_way = look.scan.items.iter().find_map(|(path, l)| {
            let (above, name) = split(path);
            let parent = look
                .at
                .get(above)
                .filter(|_| l.dir && !look.at.contains_key(path))?;
            let id = *look.names.get(&(*parent, collision_key(name)))?;
            let moves = look.base.contains_key(&id)
                && look.place.contains_key(&id)
                && !look.remote_moved(id)
                && look.local_moved(id);
            moves.then_some(id)
        });
        let Some(id) = in_the_way else {
            return Ok(false);
        };
        let mut e = look.base[&id].clone();
        let part = Id::random().hex();
        let name = format!("{} (moving {})", cut(&e.name), &part[..8]);
        let (was, above) = (e.name.clone(), e.parent.clone());
        let done = self.change(|s| {
            let same = s.catalog.node(id).filter(|n| {
                !s.catalog.in_trash(id) && n.name == was.as_bytes() && n.parent.hex() == above
            });
            let n = same.ok_or_else(|| ArchiveError::invalid("it moved in the vault too"))?;
            Ok(moved(s, n, n.parent, &name))
        })?;
        if let Err(why) = done {
            self.note(&look.place[&id].clone(), why);
            self.wait();
            return Ok(false);
        }
        e.name = name;
        self.base.agree(id, &e)?;
        Ok(true)
    }

    fn shifted(&mut self, look: &Look, from: &str, to: &str) -> Pass<bool> {
        self.step()?;
        let done = look.root.rename(from, to);
        self.step()?;
        if let Err(e) = &done {
            self.note(from, e.to_string());
            self.wait();
        }
        Ok(done.is_ok())
    }

    /// Versions and new files. True when something changed here.
    fn contents(&mut self, look: &mut Look) -> Pass<bool> {
        let mut acted = false;
        for id in look.order.clone() {
            let r = &look.remote[&id];
            if r.dir {
                continue;
            }
            let Some(version) = r.version else { continue };
            if !look.base.contains_key(&id) {
                let Some(path) = look.home(id) else { continue };
                let free = !look.scan.items.contains_key(&path)
                    && !look.scan.covered.contains(&path)
                    && !look.busy.contains(&path);
                acted |= free && self.fetch(look, id, &path, None)?;
                continue;
            }
            let Some(path) = look.place.get(&id).cloned() else {
                continue;
            };
            if look.busy.contains(&path) {
                continue;
            }
            let Some(changed) = self.local_changed(look, id)? else {
                continue;
            };
            match (changed, look.remote_changed(id)) {
                (false, false) => {}
                (true, false) => self.send(look, &path, Some((id, version)))?,
                (false, true) => {
                    let old = look.scan.items[&path].stat;
                    acted |= self.fetch(look, id, &path, Some(old))?;
                }
                (true, true) => {
                    let (Some(a), Some(b)) =
                        (self.digest(look, &path)?, self.remote_digest(look, id)?)
                    else {
                        continue;
                    };
                    if a == b {
                        let stat = look.scan.items[&path].stat;
                        let mut e = look.base[&id].clone();
                        (e.version, e.digest, e.stat) =
                            (Some(version.hex()), Some(hexed(&a)), stat);
                        self.base.agree(id, &e)?;
                        look.base.insert(id, e);
                    } else {
                        self.aside(look, &path, Some(id))?;
                        acted = true;
                    }
                }
            }
        }
        let new = look
            .scan
            .items
            .iter()
            .filter(|(p, l)| !l.dir && !look.at.contains_key(*p));
        let new: Vec<String> = new.map(|(p, _)| p.clone()).collect();
        let mut used = HashSet::new();
        for path in new {
            let (above, name) = split(&path);
            let Some(parent) = look.at.get(above).copied() else {
                continue;
            };
            if look.busy.contains(&path) || !self.name_fits(look, parent, &path, None) {
                continue;
            }
            if parent != look.folder && !look.remote.contains_key(&parent) {
                continue;
            }
            if !used.insert((parent, collision_key(name))) {
                self.note(
                    &path,
                    "its name looks like another one here; give it another name",
                );
                continue;
            }
            self.send(look, &path, None)?;
        }
        Ok(acted)
    }

    fn send(&mut self, look: &Look, path: &str, over: Option<(Id, Id)>) -> Pass<()> {
        let stat = look.scan.items[path].stat;
        if !self.rested(path, &stat) {
            return Ok(());
        }
        match look.root.unwritten(path) {
            Ok(true) => {}
            Ok(false) => {
                self.wait();
                return Ok(());
            }
            Err(e) => {
                self.note(path, io_note(e));
                return Ok(());
            }
        }
        let (folder, name) = match over {
            Some((id, _)) => (look.remote[&id].parent, look.remote[&id].name.clone()),
            None => {
                let (above, name) = split(path);
                (look.at[above], name.to_string())
            }
        };
        let tag = format!("sync:{}:{}", self.conf.id, Id::random().hex());
        let sent = Sent {
            path: path.into(),
            parent: folder.hex(),
            stat,
            over: over.map(|(id, v)| (id.hex(), v.hex())),
            head: look.s.head().0,
        };
        self.step()?;
        self.base.send(&tag, &sent)?;
        self.step()?;
        let done = self.vault.upload(&Upload {
            tag: tag.clone(),
            source: self.conf.root.join(path),
            sealed: None,
            size: stat.size,
            folder,
            name,
            on: On::Exactly(over),
        });
        self.step()?;
        if let Err(e) = done {
            self.base.arrived(&tag)?;
            self.note(path, e.message);
            self.wait();
            return Ok(());
        }
        // The upload holds on to what it found when it was queued.
        if look.root.look(path).ok().flatten().map(|l| l.stat) != Some(stat)
            && self.vault.cancel(&tag).is_ok()
        {
            self.base.arrived(&tag)?;
        }
        self.wait();
        Ok(())
    }

    /// Downloads a version beside and puts it in place in one step. `old` is
    /// the local file that it replaces.
    fn fetch(&mut self, look: &mut Look, id: Id, path: &str, old: Option<Stat>) -> Pass<bool> {
        let free = |r: &Root| Ok::<_, io::Error>(r.unwritten(path)? && r.replaceable(path)?);
        if old.is_some() && !free(&look.root).unwrap_or(false) {
            self.wait();
            return Ok(false);
        }
        let s = look.s.clone();
        let Some(v) = s.catalog.node(id).and_then(|n| n.current_version()) else {
            return Ok(false);
        };
        let name = Id::random().hex();
        let (part, swap) = (format!("part-{name}"), format!("swap-{name}"));
        let facts = match self.write_part(look, v, &part) {
            Ok(f) => f,
            Err(Halt::Crash) => return Err(Halt::Crash),
            Err(Halt::Later(why)) => {
                let _ = look.root.drop_part(&part);
                self.step()?;
                if !self.vault.online() {
                    return Err(Halt::Later("the service is not reachable".into()));
                }
                self.note(path, why);
                return Ok(false);
            }
            Err(e) => return Err(e),
        };
        let (part, swap_at) = (join(BESIDE, &part), join(BESIDE, &swap));
        self.step()?;
        let placed = (|| -> io::Result<Option<Stat>> {
            let Some(old) = old else {
                look.root.rename(&part, path)?;
                return Ok(None);
            };
            look.root.like(path, &part)?;
            look.root.rename(&part, &swap_at)?;
            look.root.exchange(&swap_at, path)?;
            Ok(Some(old))
        })();
        let old = match placed {
            Ok(o) => o,
            Err(e) => {
                let _ = look.root.drop_part(split(&part).1);
                let now = look.root.look(path).ok().flatten().map(|l| l.stat);
                let stays = match (now, old) {
                    (Some(now), Some(old)) => now.same_contents(&old),
                    (now, old) => now == old,
                };
                if stays {
                    let _ = look.root.drop_part(&swap);
                }
                self.wait();
                if e.kind() != io::ErrorKind::AlreadyExists && e.kind() != io::ErrorKind::NotFound {
                    self.note(path, io_note(e));
                }
                return Ok(false);
            }
        };
        self.step()?;
        if let Some(old) = old {
            // The vault has the version that was replaced, and nothing else
            // may be lost with it.
            let was = look.root.look(&swap_at).ok().flatten();
            let unwritten = look.root.unwritten(&swap_at).unwrap_or(false);
            if unwritten && was.is_some_and(|w| w.stat.same_contents(&old)) {
                let _ = look.root.drop_part(&swap);
            } else {
                let beside = self.beside(look, path);
                if let Err(e) = look.root.rename(&swap_at, &beside) {
                    self.note(path, io_note(e));
                }
            }
        }
        self.step()?;
        if let Ok(Some(l)) = look.root.look(path) {
            // Only what this pass wrote is agreed on.
            if l.stat.size == facts.size && l.stat.mtime_ns == facts.mtime_ns {
                look.scan.items.insert(path.into(), l);
                self.agree_file(look, id, path, l, hexed(&facts.digest))?;
            }
        }
        Ok(true)
    }

    /// The version may be downloaded for an entry that has moved here, so its
    /// agreed place stays what it was.
    fn agree_file(
        &mut self,
        look: &mut Look,
        id: Id,
        path: &str,
        l: Local,
        digest: String,
    ) -> Pass<()> {
        let was = look
            .base
            .get(&id)
            .map(|e| (e.parent.clone(), e.name.clone()));
        let r = &look.remote[&id];
        let (parent, name) = was.unwrap_or((r.parent.hex(), r.name.clone()));
        let e = Entry {
            parent,
            name,
            dir: false,
            version: r.version.map(|v| v.hex()),
            digest: Some(digest),
            stat: l.stat,
        };
        self.base.agree(id, &e)?;
        look.agreed(id, path, e);
        Ok(())
    }

    fn write_part(
        &mut self,
        look: &Look,
        v: &drive_archive::catalog::VersionEntry,
        part: &str,
    ) -> Pass<crate::reader::Facts> {
        let later = |e: io::Error| Halt::Later(e.to_string());
        let read = |e: ArchiveError| Halt::Later(e.message);
        let facts = self.reader.whole(&look.s, v).map_err(read)?;
        let mut out = look.root.part(part).map_err(later)?;
        let mut hash = blake3::Hasher::new();
        let mut at = 0;
        while at < facts.size {
            self.step()?;
            let bytes = self.reader.read(&look.s, v, at, CHUNK).map_err(read)?;
            if bytes.is_empty() {
                return Err(Halt::Later("the version ends too early".into()));
            }
            hash.update(&bytes);
            out.write_all(&bytes).map_err(later)?;
            at += bytes.len() as u64;
        }
        if *hash.finalize().as_bytes() != facts.digest {
            return Err(Halt::Later("the version does not verify".into()));
        }
        let times = std::fs::FileTimes::new()
            .set_accessed(std::time::SystemTime::now())
            .set_modified(time_of(facts.mtime_ns));
        out.set_times(times).map_err(later)?;
        out.sync_all().map_err(later)?;
        Ok(facts)
    }

    /// Deletions of one side are carried to the other, into its trash.
    fn deletions(&mut self, look: &mut Look) -> Pass<bool> {
        let (mut there, mut here) = (HashSet::new(), HashSet::new());
        let ids: Vec<Id> = look.base.keys().copied().collect();
        for id in ids {
            if look.hidden.contains(&id) {
                continue;
            }
            match (look.place.contains_key(&id), look.remote.contains_key(&id)) {
                (false, true) if !look.scan.blind && !look.covered(id) => there.insert(id),
                (true, false) if self.local_stays(look, id)? == Some(false) => here.insert(id),
                _ => false,
            };
        }
        self.missing.retain(|id, _| there.contains(id));
        // An approval is for the deletion that was named. Once that is done,
        // or the files are back, the same files need another one.
        let mut approved: HashSet<String> = self.base.fact("approved")?.unwrap_or_default();
        let named = approved.len();
        approved.retain(|a| there.union(&here).any(|id| id.hex() == *a));
        if approved.len() != named {
            self.base.note("approved", &approved)?;
        }
        let mut unsure: HashSet<Id> = HashSet::new();
        for id in &there {
            let since = *self.missing.entry(*id).or_insert_with(Instant::now);
            if since.elapsed() < self.rest {
                unsure.insert(*id);
            }
        }
        if !unsure.is_empty() {
            // A folder goes as a whole, so all of them wait.
            self.wait();
            there.clear();
        }
        if there.is_empty() && here.is_empty() {
            self.asked.clear();
            return Ok(false);
        }

        let new = |set: &HashSet<Id>| -> Vec<Id> {
            let files = set
                .iter()
                .filter(|id| !look.base[id].dir && !approved.contains(&id.hex()));
            files.copied().collect()
        };
        let (a, b) = (new(&there), new(&here));
        let count = a.len() + b.len();
        let time = (now_ns() / 1_000_000_000) as u64;
        let mut recent: Vec<(u64, usize)> = self.base.fact("deleted")?.unwrap_or_default();
        recent.retain(|(t, _)| t + HOUR > time);
        let before: usize = recent.iter().map(|r| r.1).sum();
        let all = look.base.values().filter(|e| !e.dir).count() + before;
        let sum = count + before;
        if count > 0 && (sum > MANY || (sum >= SOME && sum * 4 > all)) {
            let mut names: Vec<String> = a.iter().chain(&b).map(|id| look.shown(*id)).collect();
            names.sort();
            names.truncate(SHOWN);
            let mut all: Vec<String> = there.union(&here).map(Id::hex).collect();
            all.sort();
            self.report.question = Some(Question {
                id: hexed(blake3::hash(all.concat().as_bytes()).as_bytes()),
                in_vault: a.len(),
                here: b.len(),
                names,
            });
            self.asked = there.union(&here).copied().collect();
            return Ok(false);
        }
        self.asked.clear();
        if count > 0 {
            recent.push((time, count));
            self.base.note("deleted", &recent)?;
        }
        let mut acted = self.delete_there(look, &there)?;
        acted |= self.delete_here(look, &here)?;
        Ok(acted)
    }

    /// What is missing here goes to the trash of the vault.
    fn delete_there(&mut self, look: &Look, ids: &HashSet<Id>) -> Pass<bool> {
        if ids.is_empty() {
            return Ok(false);
        }
        // The disk may have gone since it was read.
        self.root()?;
        for id in ids {
            let e = &look.base[id];
            let above = Id::parse_hex(&e.parent)
                .ok()
                .and_then(|p| look.place.get(&p));
            let Some(above) = above else { continue };
            // Nothing, or what this pass saw there: a file can have become a
            // folder with the same name.
            let path = join(above, &e.name);
            let what = |l: Local| (l.dir, l.stat.ino);
            let seen = look.scan.items.get(&path).copied().map(what);
            if !look.root.look(&path).is_ok_and(|l| l.map(what) == seen) {
                self.wait();
                return Ok(false);
            }
        }
        let base = &look.base;
        let tops: Vec<Id> = ids
            .iter()
            .filter(|id| !ids.contains(&look.remote[id].parent))
            .copied()
            .collect();
        let mut acted = false;
        for batch in tops.chunks(BATCH) {
            let mut gone: Vec<Id> = Vec::new();
            let done = self.change(|s| {
                gone.clear();
                let below = s.catalog.child_index();
                let mut ops = Vec::new();
                for top in batch {
                    // Another device may have changed something meanwhile.
                    let mut tree = Vec::new();
                    let mut todo = vec![*top];
                    let same = s.catalog.in_trash(*top)
                        || loop {
                            let Some(id) = todo.pop() else { break true };
                            let (Some(n), Some(e)) = (s.catalog.node(id), base.get(&id)) else {
                                break false;
                            };
                            let version = n.current_version().map(|v| v.version_id.hex());
                            let as_agreed = n.parent.hex() == e.parent
                                && n.name == e.name.as_bytes()
                                && version == e.version;
                            if !ids.contains(&id) || !as_agreed {
                                break false;
                            }
                            tree.push(id);
                            let live = below
                                .get(&id)
                                .into_iter()
                                .flatten()
                                .filter(|c| c.trashed.is_none() && !c.purged);
                            todo.extend(live.map(|c| c.id));
                        };
                    if same && !tree.is_empty() {
                        ops.push(Operation::new(OpKind::Trash, *top));
                        gone.extend(tree);
                    }
                }
                Ok(ops)
            })?;
            match done {
                Ok(()) => {
                    self.base.forget(&gone)?;
                    acted |= !gone.is_empty();
                    self.waits |= gone.is_empty();
                }
                Err(why) => {
                    self.note(&look.shown(batch[0]), why);
                    self.wait();
                }
            }
        }
        Ok(acted)
    }

    /// What the vault lost goes to the trash of this computer.
    fn delete_here(&mut self, look: &mut Look, ids: &HashSet<Id>) -> Pass<bool> {
        let top = |id: &&Id| {
            let above = look.at.get(split(&look.place[*id]).0);
            !above.is_some_and(|p| ids.contains(p))
        };
        let tops: Vec<Id> = ids.iter().filter(top).copied().collect();
        let mut acted = false;
        for id in tops {
            let path = look.place[&id].clone();
            let was = look.scan.items[&path];
            let same = match look.root.look(&path) {
                Ok(Some(l)) if !l.dir => l == was && look.root.unwritten(&path).unwrap_or(false),
                Ok(Some(l)) if was.dir && l.stat.ino == was.stat.ino => {
                    let inside = format!("{path}/");
                    let before = look.scan.items.range(inside.clone()..);
                    let before: BTreeMap<_, _> = before
                        .take_while(|(p, _)| p.starts_with(&inside))
                        .map(|(p, l)| (p.clone(), *l))
                        .collect();
                    look.root
                        .scan(&path, &self.ignore)
                        .is_ok_and(|s| s.items == before && s.covered.is_empty())
                }
                _ => false,
            };
            if !same {
                self.wait();
                continue;
            }
            self.step()?;
            if let Err(e) = look.root.discard(&path, self.trash.as_deref()) {
                self.note(&path, format!("it could not go to the trash: {e}"));
                continue;
            }
            self.step()?;
            let inside = format!("{path}/");
            let below = look
                .place
                .iter()
                .filter(|(_, p)| **p == path || p.starts_with(&inside));
            let gone: Vec<Id> = below.map(|(id, _)| *id).collect();
            self.base.forget(&gone)?;
            acted = true;
        }
        Ok(acted)
    }
}

impl Look {
    /// The path of an agreed entry for the person.
    fn shown(&self, id: Id) -> String {
        if let Some(p) = self.place.get(&id) {
            return p.clone();
        }
        let Some(e) = self.base.get(&id) else {
            return String::new();
        };
        let above = Id::parse_hex(&e.parent).map(|p| self.shown(p));
        join(&above.unwrap_or_default(), &e.name)
    }
}

/// Whether the vault has something below an entry that is missing here and
/// that is not just the agreed state.
fn remote_stays(look: &Look, id: Id, known: &mut HashMap<Id, bool>) -> bool {
    if let Some(k) = known.get(&id) {
        return *k;
    }
    let stays = look.hidden.contains(&id)
        || !look.base.contains_key(&id)
        || look.place.contains_key(&id)
        || look.covered(id)
        || look.remote.get(&id).is_none_or(|r| {
            look.remote_moved(id)
                || look.remote_changed(id)
                || (r.dir
                    && below(look, id)
                        .into_iter()
                        .any(|c| remote_stays(look, c, known)))
        });
    known.insert(id, stays);
    stays
}

/// Every live entry directly in a folder of the vault, also hidden ones.
fn below(look: &Look, id: Id) -> Vec<Id> {
    let all = look.s.catalog.children(id).into_iter();
    all.filter(|n| n.trashed.is_none() && !n.purged)
        .map(|n| n.id)
        .collect()
}

/// The operations that bring an entry of the vault to a place.
fn moved(s: &Session, n: &Node, to: Id, name: &str) -> Vec<Operation> {
    let rename = |name: &[u8]| {
        let mut op = Operation::new(OpKind::Rename, n.id);
        op.name = Some(name.to_vec());
        op
    };
    let mut ops = Vec::new();
    if n.parent != to {
        // On the way it must not have the name of another entry there.
        let like = s.catalog.children_like(to, &n.name_text());
        if n.name != name.as_bytes() && !like.is_empty() {
            ops.push(rename(n.id.hex().as_bytes()));
        }
        let mut op = Operation::new(OpKind::Move, n.id);
        op.parent_id = Some(to);
        ops.push(op);
    }
    if n.name != name.as_bytes() {
        ops.push(rename(name.as_bytes()));
    }
    ops
}

/// A path whose name has room for an addition.
fn cut(path: &str) -> &str {
    let from = path.len() - split(path).1.len();
    let mut end = path.len().min(from + 220);
    while !path.is_char_boundary(end) {
        end -= 1;
    }
    &path[..end]
}
