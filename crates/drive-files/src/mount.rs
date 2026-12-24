//! The vault as a file system. [`Desk`] holds what programs see: the
//! verified catalog with the staging files on top of it. It lives as long as
//! the vault is unlocked, also without a mount, because uploads of staging
//! files go on after the folder is gone. `fs` hands the calls of the kernel
//! to it.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use drive_archive::catalog::{Node, NodeKind, VersionEntry};
use drive_archive::model::{OpKind, Operation};
use drive_archive::names::{self, NameProblem};
use drive_archive::{ArchiveError, ErrorKind, Id};
use drive_client::{view, Session};
use fuser::Errno;

use crate::reader::Reader;
use crate::sealed::Sealed;
use crate::staging::{Row, Staging};
use crate::vault::{Carried, On, Upload, Vault};
use crate::{helper, test_ms};

mod fs;

type Answer<T> = Result<T, Errno>;

pub(crate) const ROOT: u64 = 1;
/// How long a closed file rests before it is sent, so that a program can
/// still give it its final name or delete it.
const REST: u64 = 2000;
/// How long a call waits for an upload that is being published right now.
const PUBLISHING: Duration = Duration::from_secs(30);
/// The next try after an upload that could not be queued.
const AGAIN: Duration = Duration::from_secs(5);
/// How much of a file is copied at once into its staging file.
const PIECE: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    Node(Id),
    /// Only a staging file so far.
    New,
}

struct Staged {
    id: String,
    file: Arc<Mutex<Sealed>>,
    row: Row,
    /// Something changed since the last upload was queued.
    dirty: bool,
    /// It has no name any more and lives only for those who have it open.
    unlinked: bool,
    ready: Instant,
}

impl Staged {
    fn node(&self) -> Option<Id> {
        self.row.node.as_ref().and_then(|n| Id::parse_hex(n).ok())
    }
    fn folder(&self) -> Id {
        Id::parse_hex(&self.row.folder).unwrap_or(Id::ZERO)
    }
}

struct Handle {
    ino: u64,
    writes: bool,
    version: Option<VersionEntry>,
    started: u64,
}

/// One entry of a folder as a program reads it.
#[derive(Clone)]
pub(crate) struct Entry {
    pub ino: u64,
    pub folder: bool,
    pub name: Vec<u8>,
}

#[derive(Clone, Copy)]
pub(crate) struct Facts {
    pub ino: u64,
    pub folder: bool,
    pub size: u64,
    pub mtime_ns: i64,
}

#[derive(Default)]
struct State {
    next: u64,
    what: HashMap<u64, What>,
    by_node: HashMap<Id, u64>,
    staged: HashMap<u64, Staged>,
    /// The staging files by their folder and name.
    names: HashMap<(Id, String), u64>,
    /// Staging files that only an upload still reads.
    left: Vec<(String, Row, u64)>,
    handles: HashMap<u64, Handle>,
    lists: HashMap<u64, Arc<Vec<Entry>>>,
    /// Who makes a staging file for this inode now.
    making: HashMap<u64, Arc<Mutex<()>>>,
}

impl State {
    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn ino_of(&mut self, node: Id) -> u64 {
        if let Some(i) = self.by_node.get(&node) {
            return *i;
        }
        let i = self.number();
        self.by_node.insert(node, i);
        self.what.insert(i, What::Node(node));
        i
    }

    fn users(&self, ino: u64, writing: bool) -> usize {
        let of = |h: &&Handle| h.ino == ino && (h.writes || !writing);
        self.handles.values().filter(of).count()
    }

    fn name(&mut self, ino: u64) {
        if let Some(st) = self.staged.get(&ino).filter(|s| !s.unlinked) {
            self.names.insert((st.folder(), st.row.name.clone()), ino);
        }
    }

    fn unname(&mut self, ino: u64) {
        if let Some(st) = self.staged.get(&ino) {
            let key = (st.folder(), st.row.name.clone());
            if self.names.get(&key) == Some(&ino) {
                self.names.remove(&key);
            }
        }
    }
}

/// What the mount shows of a vault, and what was written there.
pub struct Desk {
    vault: Arc<dyn Vault>,
    reader: Reader,
    staging: Mutex<Staging>,
    state: Mutex<State>,
    /// Names change one at a time.
    turn: Mutex<()>,
    /// The vault is locked: nothing is served any more.
    closed: AtomicBool,
    /// The bytes that are staged and that the vault does not count yet.
    waiting: AtomicU64,
    rest: Duration,
    mounted: Mutex<Option<helper::Attached>>,
}

fn now_ns() -> i64 {
    let t = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    t.map_or(0, |d| d.as_nanos() as i64)
}

/// The vault as an error of the system.
fn errno(e: &ArchiveError) -> Errno {
    let m = &e.message;
    match e.kind {
        ErrorKind::Access => Errno::ENETUNREACH,
        ErrorKind::Missing => Errno::ENOENT,
        _ if m.contains("quotaExceeded") => Errno::EDQUOT,
        _ if m.starts_with("a sibling named") || m.starts_with("name collision") => Errno::EEXIST,
        _ => Errno::EIO,
    }
}

fn io(e: std::io::Error) -> Errno {
    match e.raw_os_error() {
        Some(c) => Errno::from_i32(c),
        None if e.kind() == std::io::ErrorKind::FileTooLarge => Errno::EFBIG,
        None => Errno::EIO,
    }
}

fn checked(name: &[u8]) -> Answer<&str> {
    names::check(name).map_err(|p| match p {
        NameProblem::TooLong => Errno::ENAMETOOLONG,
        _ => Errno::EINVAL,
    })
}

/// A node that people see: live, not of the system, with a valid name.
fn shown(n: &Node) -> bool {
    !n.purged && n.trashed.is_none() && !n.is_system() && n.name_problem().is_none()
}

fn child<'s>(s: &'s Session, folder: Id, name: &str) -> Option<&'s Node> {
    s.catalog
        .children_like(folder, name)
        .into_iter()
        .find(|n| n.name == name.as_bytes() && shown(n))
}

fn alive(s: &Session, id: Id) -> Option<&Node> {
    let n = s.catalog.node(id)?;
    (!n.purged && !s.catalog.in_trash(id)).then_some(n)
}

/// The operations that put a node into a folder under a name.
fn placing(n: &Node, folder: Id, name: &str) -> Vec<Operation> {
    let mut ops = Vec::new();
    if n.parent != folder {
        let mut op = Operation::new(OpKind::Move, n.id);
        op.parent_id = Some(folder);
        ops.push(op);
    }
    if n.name != name.as_bytes() {
        let mut op = Operation::new(OpKind::Rename, n.id);
        op.name = Some(name.as_bytes().to_vec());
        ops.push(op);
    }
    ops
}

impl Desk {
    /// Opens what this device keeps for the mount of a vault in `dir`, and
    /// goes on with what an earlier process left there.
    pub fn open(vault: Arc<dyn Vault>, dir: &Path) -> Result<Arc<Self>, String> {
        let key = vault.key().map_err(|e| e.message)?;
        let staging = Staging::open(dir, &key)?;
        let mut state = State {
            next: ROOT,
            ..State::default()
        };
        let mut waiting = 0;
        for (id, row) in staging.all()? {
            let file = match Sealed::open(&staging.path(&id), &row.key, true) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("the staging file {id} cannot be read and stays: {e}");
                    continue;
                }
            };
            if row.left {
                state.left.push((id, row, 0));
                continue;
            }
            waiting += file.size();
            // Several staging files of one node cannot be: the later wins.
            let node = row.node.as_ref().and_then(|n| Id::parse_hex(n).ok());
            let ino = match node {
                Some(n) => state.ino_of(n),
                None => {
                    let i = state.number();
                    state.what.insert(i, What::New);
                    i
                }
            };
            let dirty = row.tag.is_none();
            state.staged.insert(
                ino,
                Staged {
                    id,
                    file: Arc::new(Mutex::new(file)),
                    row,
                    dirty,
                    unlinked: false,
                    ready: Instant::now(),
                },
            );
            state.name(ino);
        }
        Ok(Arc::new(Self {
            vault,
            reader: Reader::default(),
            staging: Mutex::new(staging),
            state: Mutex::new(state),
            turn: Mutex::default(),
            closed: AtomicBool::new(false),
            waiting: AtomicU64::new(waiting),
            rest: test_ms("DRIVE_TEST_MOUNT_REST_MS", REST),
            mounted: Mutex::default(),
        }))
    }

    /// Whether a folder holds staging files, so that they are taken up also
    /// without a mount.
    pub fn has_work(dir: &Path) -> bool {
        std::fs::read_dir(dir.join("staging")).is_ok_and(|mut d| d.next().is_some())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("state")
    }

    fn session(&self) -> Answer<Arc<Session>> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(Errno::EIO);
        }
        self.vault.session().map_err(|e| errno(&e))
    }

    fn online(&self) -> Answer<()> {
        match self.vault.online() {
            true => Ok(()),
            false => Err(Errno::ENETUNREACH),
        }
    }

    /// How many files are staged and not in the vault.
    pub fn staged(&self) -> usize {
        let st = self.state();
        st.staged.values().filter(|s| !s.unlinked).count()
    }

    /// The folder where the vault is shown.
    pub fn dir(&self) -> Option<std::path::PathBuf> {
        // While it is being attached it is not there yet.
        let m = self.mounted.try_lock().ok()?;
        m.as_ref()
            .map(|a| a.dir.clone())
            .filter(|d| helper::is_ours(d))
    }

    // -- Reading ---------------------------------------------------------

    fn folder(&self, s: &Session, ino: u64) -> Answer<Id> {
        if ino == ROOT {
            return s.catalog.root.ok_or(Errno::EIO);
        }
        let what = self.state().what.get(&ino).copied();
        match what {
            Some(What::Node(id)) => match alive(s, id) {
                Some(n) if n.kind == NodeKind::Folder => Ok(id),
                Some(_) => Err(Errno::ENOTDIR),
                None => Err(Errno::ENOENT),
            },
            Some(What::New) => Err(Errno::ENOTDIR),
            None => Err(Errno::ENOENT),
        }
    }

    /// The inode with a name in a folder: a staging file goes before what
    /// the vault has there.
    fn find(&self, s: &Session, folder: Id, name: &str) -> Option<u64> {
        let mut st = self.state();
        if let Some(i) = st.names.get(&(folder, name.to_string())) {
            let i = *i;
            // A file of the vault is where the vault says.
            let node = st.staged.get(&i).and_then(Staged::node);
            if node.and_then(|n| alive(s, n)).is_none() {
                return Some(i);
            }
        }
        child(s, folder, name).map(|n| st.ino_of(n.id))
    }

    pub(crate) fn lookup(&self, parent: u64, name: &[u8]) -> Answer<Facts> {
        let s = self.session()?;
        let folder = self.folder(&s, parent)?;
        let name = std::str::from_utf8(name).map_err(|_| Errno::ENOENT)?;
        let ino = self.find(&s, folder, name).ok_or(Errno::ENOENT)?;
        self.facts(ino)
    }

    pub(crate) fn facts(&self, ino: u64) -> Answer<Facts> {
        let s = self.session()?;
        let what = {
            let st = self.state();
            if let Some(f) = st.staged.get(&ino) {
                return Ok(Facts {
                    ino,
                    folder: false,
                    size: f.file.lock().expect("staging").size(),
                    mtime_ns: f.row.mtime_ns,
                });
            }
            match ino {
                ROOT => What::Node(s.catalog.root.ok_or(Errno::EIO)?),
                _ => *st.what.get(&ino).ok_or(Errno::ENOENT)?,
            }
        };
        let What::Node(id) = what else {
            return Err(Errno::ENOENT);
        };
        let n = alive(&s, id).ok_or(Errno::ENOENT)?;
        let folder = n.kind == NodeKind::Folder;
        let (size, mtime_ns) = match n.current_version() {
            Some(v) if !folder => self.reader.facts(&s, v).map_err(|e| errno(&e))?,
            _ => (0, n.mtime_ns.unwrap_or(0)),
        };
        Ok(Facts {
            ino,
            folder,
            size,
            mtime_ns,
        })
    }

    /// The entries of a folder, as they are now.
    pub(crate) fn list(&self, ino: u64) -> Answer<u64> {
        let s = self.session()?;
        let folder = self.folder(&s, ino)?;
        let parent = match alive(&s, folder).map(|n| n.parent) {
            Some(p) if ino != ROOT && Some(p) != s.catalog.root => self.state().ino_of(p),
            _ => ROOT,
        };
        let mut st = self.state();
        let mut out = vec![
            Entry {
                ino,
                folder: true,
                name: b".".to_vec(),
            },
            Entry {
                ino: parent,
                folder: true,
                name: b"..".to_vec(),
            },
        ];
        let mut seen = HashSet::new();
        let own: Vec<(u64, String)> = st
            .names
            .iter()
            .filter(|((f, _), i)| {
                let node = st.staged.get(*i).and_then(Staged::node);
                *f == folder && node.and_then(|n| alive(&s, n)).is_none()
            })
            .map(|((_, name), i)| (*i, name.clone()))
            .collect();
        for (ino, name) in own {
            let name = name.into_bytes();
            seen.insert(name.clone());
            out.push(Entry {
                ino,
                folder: false,
                name,
            });
        }
        for n in s.catalog.children(folder) {
            if shown(n) && !seen.contains(&n.name) {
                out.push(Entry {
                    ino: st.ino_of(n.id),
                    folder: n.kind == NodeKind::Folder,
                    name: n.name.clone(),
                });
            }
        }
        let fh = st.number();
        st.lists.insert(fh, Arc::new(out));
        Ok(fh)
    }

    pub(crate) fn listed(&self, fh: u64) -> Answer<Arc<Vec<Entry>>> {
        self.state().lists.get(&fh).cloned().ok_or(Errno::EBADF)
    }

    pub(crate) fn end_list(&self, fh: u64) {
        self.state().lists.remove(&fh);
    }

    fn version_of(&self, s: &Session, ino: u64) -> Option<VersionEntry> {
        let what = self.state().what.get(&ino).copied();
        match what {
            Some(What::Node(id)) => alive(s, id)?.current_version().cloned(),
            _ => None,
        }
    }

    pub(crate) fn open_file(&self, ino: u64, writes: bool) -> Answer<u64> {
        let s = self.session()?;
        let staged = self.state().staged.contains_key(&ino);
        if !staged {
            if self.facts(ino)?.folder {
                return Err(Errno::EISDIR);
            }
            if writes {
                self.online()?;
            }
        }
        let version = self.version_of(&s, ino);
        let mut st = self.state();
        let fh = st.number();
        st.handles.insert(
            fh,
            Handle {
                ino,
                writes,
                version,
                started: s.head().0,
            },
        );
        Ok(fh)
    }

    pub(crate) fn read(&self, fh: u64, offset: u64, len: u64) -> Answer<Vec<u8>> {
        let s = self.session()?;
        let (staged, version) = {
            let st = self.state();
            let h = st.handles.get(&fh).ok_or(Errno::EBADF)?;
            let staged = st.staged.get(&h.ino).map(|f| f.file.clone());
            (staged, h.version.clone())
        };
        if let Some(f) = staged {
            let f = f.lock().expect("staging");
            let mut buf = vec![0; len.min(f.size().saturating_sub(offset)) as usize];
            let n = f.read_at(&mut buf, offset).map_err(io)?;
            buf.truncate(n);
            return Ok(buf);
        }
        match version {
            Some(v) => self
                .reader
                .read(&s, &v, offset, len)
                .map_err(|e| match e.kind {
                    ErrorKind::Missing => Errno::EIO,
                    _ => errno(&e),
                }),
            None => Ok(Vec::new()),
        }
    }

    // -- Writing ---------------------------------------------------------

    /// Room in the vault for so many bytes more.
    fn room(&self, more: u64) -> Answer<()> {
        match self.vault.space() {
            Some((free, _)) if self.waiting.load(Ordering::SeqCst).saturating_add(more) > free => {
                Err(Errno::EDQUOT)
            }
            _ => Ok(()),
        }
    }

    fn put(&self, id: &str, row: &Row) -> Answer<()> {
        let staging = self.staging.lock().expect("staging");
        staging.put(id, row).map_err(io)
    }

    fn new_file(&self) -> Answer<(String, Sealed, [u8; 32])> {
        let id = Id::random().hex();
        let path = self.staging.lock().expect("staging").path(&id);
        let (file, key) = Sealed::create(&path).map_err(io)?;
        Ok((id, file, key))
    }

    /// Forgets a staging file that is not in the state any more.
    fn drop_file(&self, id: &str, size: u64) {
        self.staging.lock().expect("staging").remove(id);
        let less = |w: u64| Some(w.saturating_sub(size));
        let _ = self
            .waiting
            .try_update(Ordering::SeqCst, Ordering::SeqCst, less);
    }

    pub(crate) fn create(&self, parent: u64, name: &[u8]) -> Answer<(Facts, u64)> {
        let _turn = self.turn.lock().expect("turn");
        let s = self.session()?;
        let folder = self.folder(&s, parent)?;
        let name = checked(name)?;
        if let Some(ino) = self.find(&s, folder, name) {
            let f = self.facts(ino)?;
            return Ok((f, self.open_file(ino, true)?));
        }
        self.online()?;
        self.free_name(&s, folder, name, None)?;
        self.room(0)?;
        let (id, file, key) = self.new_file()?;
        let row = Row {
            key,
            node: None,
            folder: folder.hex(),
            name: name.into(),
            mtime_ns: now_ns(),
            started: s.head().0,
            tag: None,
            left: false,
        };
        self.put(&id, &row)?;
        let ino = {
            let mut st = self.state();
            let ino = st.number();
            st.what.insert(ino, What::New);
            st.staged.insert(
                ino,
                Staged {
                    id,
                    file: Arc::new(Mutex::new(file)),
                    row,
                    dirty: true,
                    unlinked: false,
                    ready: Instant::now() + self.rest,
                },
            );
            st.name(ino);
            ino
        };
        let fh = self.open_file(ino, true)?;
        Ok((self.facts(ino)?, fh))
    }

    /// A name that nothing in the folder has, nor looks like.
    fn free_name(&self, s: &Session, folder: Id, name: &str, own: Option<Id>) -> Answer<()> {
        s.check_name(folder, name.as_bytes(), own, &[])
            .map_err(|_| Errno::EEXIST)?;
        let key = names::collision_key(name);
        let st = self.state();
        let taken = |((f, n), i): (&(Id, String), &u64)| {
            let mine = own.is_some() && st.what.get(i).copied() == own.map(What::Node);
            *f == folder && !mine && n != name && names::collision_key(n) == key
        };
        match st.names.iter().any(taken) {
            true => Err(Errno::EEXIST),
            false => Ok(()),
        }
    }

    /// Gives an inode a staging file that can be written, with the first
    /// `keep` bytes of its contents. `started` is the head that the writer
    /// knew when it opened the file.
    fn stage(&self, ino: u64, keep: u64, started: Option<u64>) -> Answer<Arc<Mutex<Sealed>>> {
        let making = self.state().making.entry(ino).or_default().clone();
        let _alone = making.lock().expect("making");
        if let Some(file) = self.thaw(ino)? {
            return Ok(file);
        }
        let s = self.session()?;
        let what = *self.state().what.get(&ino).ok_or(Errno::ENOENT)?;
        let What::Node(node) = what else {
            return Err(Errno::ENOENT);
        };
        let n = alive(&s, node).ok_or(Errno::ENOENT)?;
        if n.kind != NodeKind::File {
            return Err(Errno::EISDIR);
        }
        if started.is_none() {
            self.online()?;
        }
        let version = n.current_version().cloned();
        let (size, mtime_ns) = match &version {
            Some(v) => self.reader.facts(&s, v).map_err(|e| errno(&e))?,
            None => (0, 0),
        };
        let keep = keep.min(size);
        self.room(keep)?;
        let (id, mut file, key) = self.new_file()?;
        let row = Row {
            key,
            node: Some(node.hex()),
            folder: n.parent.hex(),
            name: n.name_text(),
            mtime_ns,
            started: started.unwrap_or(s.head().0),
            tag: None,
            left: false,
        };
        let mut at = 0;
        let filled = (|| {
            while at < keep {
                self.session()?;
                let v = version.as_ref().expect("contents have a version");
                let part = self.reader.read(&s, v, at, PIECE.min(keep - at));
                let part = part.map_err(|e| errno(&e))?;
                file.write_at(&part, at).map_err(io)?;
                at += part.len() as u64;
            }
            // Only a whole copy gets a row: half of one is never sent.
            self.put(&id, &row)
        })();
        if let Err(e) = filled {
            self.staging.lock().expect("staging").remove(&id);
            return Err(e);
        }
        self.waiting.fetch_add(keep, Ordering::SeqCst);
        let file = Arc::new(Mutex::new(file));
        let mut st = self.state();
        st.staged.insert(
            ino,
            Staged {
                id,
                file: file.clone(),
                row,
                dirty: false,
                unlinked: false,
                ready: Instant::now() + self.rest,
            },
        );
        st.name(ino);
        Ok(file)
    }

    /// The staging file of an inode, taken back from its upload. An upload
    /// that may be published keeps its file, and the writer goes on in a
    /// copy, so that no version mixes two states. None without one.
    fn thaw(&self, ino: u64) -> Answer<Option<Arc<Mutex<Sealed>>>> {
        let (tag, file) = {
            let st = self.state();
            let Some(f) = st.staged.get(&ino) else {
                return Ok(None);
            };
            (f.row.tag.clone(), f.file.clone())
        };
        let Some(tag) = tag else {
            return Ok(Some(file));
        };
        let ended = matches!(self.vault.carried(&tag), Some(Carried::Done(_)));
        if !ended && self.vault.cancel(&tag).is_ok() {
            let mut st = self.state();
            let f = st.staged.get_mut(&ino).ok_or(Errno::ENOENT)?;
            f.row.tag = None;
            f.dirty = true;
            let (id, row) = (f.id.clone(), f.row.clone());
            drop(st);
            self.put(&id, &row)?;
            return Ok(Some(file));
        }
        let (old_id, old) = {
            let st = self.state();
            let f = st.staged.get(&ino).ok_or(Errno::ENOENT)?;
            (f.id.clone(), f.row.clone())
        };
        let id = Id::random().hex();
        let (from, to) = {
            let staging = self.staging.lock().expect("staging");
            (staging.path(&old_id), staging.path(&id))
        };
        let row = Row {
            tag: None,
            ..old.clone()
        };
        let left = Row { left: true, ..old };
        let copied = std::fs::copy(&from, &to)
            .and_then(|_| Sealed::open(&to, &row.key, true))
            .map_err(io)
            .and_then(|f| self.put(&id, &row).map(|_| f));
        let copy = match copied {
            Ok(f) => f,
            Err(e) => {
                self.staging.lock().expect("staging").remove(&id);
                return Err(e);
            }
        };
        self.put(&old_id, &left)?;
        self.waiting.fetch_add(copy.size(), Ordering::SeqCst);
        let copy = Arc::new(Mutex::new(copy));
        let mut st = self.state();
        st.left.push((old_id, left, ino));
        let f = st.staged.get_mut(&ino).ok_or(Errno::ENOENT)?;
        (f.id, f.row, f.file, f.dirty) = (id, row, copy.clone(), true);
        Ok(Some(copy))
    }

    pub(crate) fn write(&self, fh: u64, offset: u64, data: &[u8]) -> Answer<()> {
        self.session()?;
        let (ino, started) = {
            let st = self.state();
            let h = st.handles.get(&fh).ok_or(Errno::EBADF)?;
            if !h.writes {
                return Err(Errno::EBADF);
            }
            (h.ino, h.started)
        };
        let file = self.stage(ino, u64::MAX, Some(started))?;
        {
            let mut f = file.lock().expect("staging");
            let before = f.size();
            let grows = (offset + data.len() as u64).saturating_sub(before);
            if grows > 0 {
                self.room(grows)?;
            }
            f.write_at(data, offset).map_err(io)?;
            self.waiting.fetch_add(f.size() - before, Ordering::SeqCst);
        }
        self.touched(ino, now_ns());
        Ok(())
    }

    fn touched(&self, ino: u64, mtime_ns: i64) {
        if let Some(f) = self.state().staged.get_mut(&ino) {
            f.row.mtime_ns = mtime_ns;
            f.dirty = true;
            f.ready = Instant::now() + self.rest;
        }
    }

    pub(crate) fn truncate(&self, ino: u64, fh: Option<u64>, size: u64) -> Answer<()> {
        let started = {
            let st = self.state();
            fh.and_then(|fh| st.handles.get(&fh)).map(|h| h.started)
        };
        let file = self.stage(ino, size, started)?;
        {
            let mut f = file.lock().expect("staging");
            let before = f.size();
            if size > before {
                self.room(size - before)?;
                f.set_size(size).map_err(io)?;
                self.waiting.fetch_add(size - before, Ordering::SeqCst);
            } else {
                f.set_size(size).map_err(io)?;
                self.waiting.fetch_sub(before - size, Ordering::SeqCst);
            }
        }
        self.touched(ino, now_ns());
        Ok(())
    }

    /// Sets the time of a staging file. The time of a file of the vault is
    /// that of its version.
    pub(crate) fn set_time(&self, ino: u64, mtime_ns: i64) -> Answer<()> {
        self.session()?;
        let making = self.state().making.entry(ino).or_default().clone();
        let _alone = making.lock().expect("making");
        let known = self.state().staged.get(&ino).map(|f| f.row.mtime_ns);
        if known.is_some_and(|t| t != mtime_ns) && self.thaw(ino)?.is_some() {
            self.touched(ino, mtime_ns);
        }
        Ok(())
    }

    /// Puts what was written on the disk, with where it belongs.
    pub(crate) fn sync(&self, fh: u64) -> Answer<()> {
        let staged = {
            let st = self.state();
            let h = st.handles.get(&fh).ok_or(Errno::EBADF)?;
            st.staged
                .get(&h.ino)
                .filter(|f| h.writes && f.dirty && !f.unlinked)
                .map(|f| (f.id.clone(), f.row.clone(), f.file.clone()))
        };
        if let Some((id, row, file)) = staged {
            file.lock().expect("staging").sync().map_err(io)?;
            self.put(&id, &row)?;
        }
        Ok(())
    }

    pub(crate) fn release(&self, fh: u64) {
        let mut st = self.state();
        let Some(h) = st.handles.remove(&fh) else {
            return;
        };
        let left = st.users(h.ino, false) == 0;
        if left {
            st.making.remove(&h.ino);
        }
        let gone = left && st.staged.get(&h.ino).is_some_and(|f| f.unlinked);
        if gone {
            self.forget(st, h.ino);
        }
    }

    /// Removes a staging file for good.
    fn forget(&self, mut st: MutexGuard<'_, State>, ino: u64) {
        let Some(f) = st.staged.remove(&ino) else {
            return;
        };
        if st.what.get(&ino) == Some(&What::New) {
            st.what.remove(&ino);
        }
        drop(st);
        let size = f.file.lock().expect("staging").size();
        self.drop_file(&f.id, size);
    }

    // -- Names -----------------------------------------------------------

    fn change(
        &self,
        mut ops: impl FnMut(&Session) -> crate::vault::Result<Vec<Operation>>,
    ) -> Answer<()> {
        self.session()?;
        self.online()?;
        self.vault
            .change(&mut |s| view::commit_all(s, &[], |s| ops(s)).map(|_| ()))
            .map_err(|e| errno(&e))
    }

    pub(crate) fn mkdir(&self, parent: u64, name: &[u8]) -> Answer<Facts> {
        let _turn = self.turn.lock().expect("turn");
        let s = self.session()?;
        let folder = self.folder(&s, parent)?;
        let name = checked(name)?;
        if self.find(&s, folder, name).is_some() {
            return Err(Errno::EEXIST);
        }
        self.free_name(&s, folder, name, None)?;
        let id = Id::random();
        self.change(|s| {
            s.check_name(folder, name.as_bytes(), None, &[])?;
            let mut op = Operation::new(OpKind::CreateFolder, id);
            op.parent_id = Some(folder);
            op.name = Some(name.as_bytes().to_vec());
            op.mtime_ns = Some(now_ns());
            Ok(vec![op])
        })?;
        let ino = self.state().ino_of(id);
        self.facts(ino)
    }

    /// Takes a staging file away from its name. An upload that is being
    /// published ends first, so that the vault can be asked about it.
    fn unstage(&self, ino: u64) -> Answer<()> {
        let until = Instant::now() + PUBLISHING;
        loop {
            let tag = {
                let st = self.state();
                let Some(f) = st.staged.get(&ino) else {
                    return Ok(());
                };
                f.row.tag.clone()
            };
            let Some(tag) = tag else { break };
            self.settle_one(ino)?;
            if !self.state().staged.contains_key(&ino) {
                return Ok(());
            }
            if self.vault.cancel(&tag).is_ok() {
                break;
            }
            if Instant::now() > until {
                return Err(Errno::EBUSY);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut st = self.state();
        st.unname(ino);
        if st.users(ino, false) > 0 {
            if let Some(f) = st.staged.get_mut(&ino) {
                f.unlinked = true;
                f.row.tag = None;
                // The open file outlives its name, and no restart brings it
                // back.
                let id = f.id.clone();
                drop(st);
                self.staging.lock().expect("staging").remove(&id);
            }
            return Ok(());
        }
        self.forget(st, ino);
        Ok(())
    }

    /// The node of the vault that an inode stands for, if it has one.
    fn node_at(&self, ino: u64) -> Option<Id> {
        let st = self.state();
        match st.what.get(&ino) {
            Some(What::Node(id)) => Some(*id),
            _ => st.staged.get(&ino).and_then(Staged::node),
        }
    }

    pub(crate) fn remove(&self, parent: u64, name: &[u8], folder: bool) -> Answer<()> {
        let _turn = self.turn.lock().expect("turn");
        let s = self.session()?;
        let within = self.folder(&s, parent)?;
        let name = std::str::from_utf8(name).map_err(|_| Errno::ENOENT)?;
        let ino = self.find(&s, within, name).ok_or(Errno::ENOENT)?;
        match (self.facts(ino)?.folder, folder) {
            (true, false) => return Err(Errno::EISDIR),
            (false, true) => return Err(Errno::ENOTDIR),
            _ => {}
        }
        if folder {
            self.empty(&s, self.folder(&s, ino)?)?;
        }
        if self.node_at(ino).is_some() {
            self.online()?;
        }
        self.unstage(ino)?;
        let Some(node) = self.node_at(ino) else {
            return Ok(());
        };
        self.change(|s| match alive(s, node) {
            Some(_) => {
                if folder {
                    let live = |n: &&Node| !n.purged && n.trashed.is_none();
                    if s.catalog.children(node).iter().any(live) {
                        return Err(ArchiveError::invalid("the folder is not empty"));
                    }
                }
                Ok(vec![Operation::new(OpKind::Trash, node)])
            }
            None => Ok(Vec::new()),
        })
    }

    /// Entries that are not shown count as well: nobody deletes them unseen.
    fn empty(&self, s: &Session, folder: Id) -> Answer<()> {
        let live = |n: &&Node| !n.purged && n.trashed.is_none();
        let used = s.catalog.children(folder).iter().any(live)
            || self.state().names.keys().any(|(f, _)| *f == folder);
        match used {
            true => Err(Errno::ENOTEMPTY),
            false => Ok(()),
        }
    }

    pub(crate) fn rename(&self, from: (u64, &[u8]), to: (u64, &[u8]), keep: bool) -> Answer<()> {
        let _turn = self.turn.lock().expect("turn");
        let s = self.session()?;
        let (from_folder, to_folder) = (self.folder(&s, from.0)?, self.folder(&s, to.0)?);
        let from_name = std::str::from_utf8(from.1).map_err(|_| Errno::ENOENT)?;
        let name = checked(to.1)?;
        let ino = self.find(&s, from_folder, from_name).ok_or(Errno::ENOENT)?;
        let there = self.find(&s, to_folder, name).filter(|i| *i != ino);
        if from_folder == to_folder && from_name == name {
            return Ok(());
        }
        let is_folder = self.facts(ino)?.folder;
        if let Some(there) = there {
            if keep {
                return Err(Errno::EEXIST);
            }
            match (is_folder, self.facts(there)?.folder) {
                (true, false) => return Err(Errno::ENOTDIR),
                (false, true) => return Err(Errno::EISDIR),
                (true, true) => self.empty(&s, self.folder(&s, there)?)?,
                _ => {}
            }
        } else {
            self.free_name(&s, to_folder, name, self.node_at(ino))?;
        }
        if is_folder
            && s.catalog
                .is_ancestor_or_self(self.folder(&s, ino)?, to_folder)
        {
            return Err(Errno::EINVAL);
        }
        // What the target has staged is replaced, whatever comes.
        let over = match there {
            Some(t) => {
                self.unstage(t)?;
                self.node_at(t)
            }
            None => None,
        };
        // A new file that was not sent takes the place of the other one: it
        // becomes its next version.
        if self.state().staged.contains_key(&ino) {
            self.settle_one(ino)?;
            self.thaw(ino)?;
        }
        let published = self.left_of(ino)?;
        if self.node_at(ino).is_none() && published.is_none() {
            let (id, row) = {
                let mut st = self.state();
                st.unname(ino);
                let f = st.staged.get_mut(&ino).ok_or(Errno::ENOENT)?;
                f.row.folder = to_folder.hex();
                f.row.name = name.into();
                f.row.node = over.map(|n| n.hex());
                f.row.started = s.head().0;
                f.dirty = true;
                f.ready = Instant::now() + self.rest;
                let kept = (f.id.clone(), f.row.clone());
                if let Some(node) = over {
                    st.what.insert(ino, What::Node(node));
                    st.by_node.insert(node, ino);
                }
                st.name(ino);
                kept
            };
            return self.put(&id, &row);
        }
        let node = self.node_at(ino).ok_or(Errno::EBUSY)?;
        self.change(|s| {
            let mut ops = Vec::new();
            if let Some(o) = over.filter(|o| alive(s, *o).is_some()) {
                ops.push(Operation::new(OpKind::Trash, o));
            }
            if over.is_none() {
                s.check_name(to_folder, name.as_bytes(), Some(node), &[])?;
            }
            let n = alive(s, node).ok_or_else(|| ArchiveError::missing("the file is gone"))?;
            ops.extend(placing(n, to_folder, name));
            Ok(ops)
        })?;
        let row = {
            let mut st = self.state();
            st.unname(ino);
            let row = st.staged.get_mut(&ino).map(|f| {
                f.row.folder = to_folder.hex();
                f.row.name = name.into();
                (f.id.clone(), f.row.clone())
            });
            st.name(ino);
            row
        };
        match row {
            Some((id, row)) => self.put(&id, &row),
            None => Ok(()),
        }
    }

    /// Waits until earlier contents of a file, which are being published,
    /// are in the vault, and says which node they became.
    fn left_of(&self, ino: u64) -> Answer<Option<Id>> {
        let until = Instant::now() + PUBLISHING;
        loop {
            self.settle_left();
            if !self.state().left.iter().any(|l| l.2 == ino) {
                return Ok(self.node_at(ino));
            }
            if Instant::now() > until {
                return Err(Errno::EBUSY);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    // -- Into the vault ----------------------------------------------------

    /// Sends what was closed and rests, and lets go of what the vault has.
    /// True while something is still to come.
    pub fn tick(&self) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        self.settle_left();
        let all: Vec<u64> = self.state().staged.keys().copied().collect();
        for ino in all {
            if self.closed.load(Ordering::SeqCst) {
                return false;
            }
            let Ok(_turn) = self.turn.try_lock() else {
                return true;
            };
            if self.settle_one(ino).is_ok() {
                self.send(ino);
            }
        }
        let st = self.state();
        !st.staged.is_empty() || !st.left.is_empty()
    }

    /// Queues the upload of one staging file whose time has come.
    fn send(&self, ino: u64) {
        let due = {
            let st = self.state();
            let writing = st.users(ino, true) > 0;
            st.staged.get(&ino).is_some_and(|f| {
                f.dirty
                    && !writing
                    && !f.unlinked
                    && f.row.tag.is_none()
                    && f.ready <= Instant::now()
                    // Two uploads of one file can overtake each other, and
                    // the older contents would end as the newest version.
                    && !st.left.iter().any(|l| l.2 == ino || same_place(&l.1, &f.row))
            })
        };
        let Ok(s) = self.session() else { return };
        // A stop between the row and the queue leaves a tag without upload.
        let (id, row, file) = {
            let mut st = self.state();
            if st.staged.get(&ino).is_some_and(|f| f.unlinked) && st.users(ino, false) == 0 {
                return self.forget(st, ino);
            }
            if due {
                st.unname(ino);
            }
            let Some(f) = st.staged.get_mut(&ino) else {
                return;
            };
            if due {
                // Another device may have renamed or moved the file.
                if let Some(n) = f.node().and_then(|n| alive(&s, n)) {
                    f.row.folder = n.parent.hex();
                    f.row.name = n.name_text();
                }
                f.row.tag = Some(format!("mount:{}", Id::random().hex()));
                f.dirty = false;
            } else if f.unlinked
                || f.row
                    .tag
                    .as_ref()
                    .is_none_or(|t| self.vault.carried(t).is_some())
            {
                return;
            }
            let kept = (f.id.clone(), f.row.clone(), f.file.clone());
            st.name(ino);
            kept
        };
        let path = self.staging.lock().expect("staging").path(&id);
        let sent = (|| {
            let size = {
                let f = file.lock().expect("staging");
                let at = SystemTime::UNIX_EPOCH;
                let at = match u64::try_from(row.mtime_ns) {
                    Ok(ns) => at + Duration::from_nanos(ns),
                    Err(_) => at - Duration::from_nanos(row.mtime_ns.unsigned_abs()),
                };
                // The version is as old as its contents.
                let _ = f.file().set_modified(at);
                f.sync().map_err(|e| e.to_string())?;
                f.size()
            };
            self.put(&id, &row).map_err(|e| format!("{e:?}"))?;
            let up = Upload {
                tag: row.tag.clone().expect("tagged"),
                source: path,
                sealed: Some(row.key),
                size,
                folder: Id::parse_hex(&row.folder).map_err(|e| e.message)?,
                name: row.name.clone(),
                on: On::Top {
                    started: row.started,
                },
            };
            self.vault.upload(&up).map_err(|e| e.message)
        })();
        if let Err(e) = sent {
            eprintln!("a file of the mount waits: {e}");
            if let Some(f) = self.state().staged.get_mut(&ino) {
                f.row.tag = None;
                f.dirty = true;
                f.ready = Instant::now() + AGAIN;
            }
        }
    }

    /// Lets go of a staging file whose version the vault has.
    fn settle_one(&self, ino: u64) -> Answer<()> {
        let s = self.session()?;
        // A writer that takes the file back cancels its upload. That is no
        // person who gave it up, and what is staged stays.
        let making = self.state().making.entry(ino).or_default().clone();
        let Ok(_alone) = making.try_lock() else {
            return Ok(());
        };
        let (tag, folder) = {
            let st = self.state();
            match st.staged.get(&ino) {
                Some(f) if f.row.tag.is_some() => (f.row.tag.clone().expect("seen"), f.folder()),
                _ => return Ok(()),
            }
        };
        let node = match self.vault.carried(&tag) {
            Some(Carried::Done(version)) => match published(&s, folder, version) {
                Some((id, _)) => Some(id),
                // The verified history does not show it yet.
                None => return Ok(()),
            },
            // The person gave it up.
            Some(Carried::Canceled) => None,
            _ => return Ok(()),
        };
        let mut st = self.state();
        st.unname(ino);
        let Some(f) = st.staged.remove(&ino) else {
            return Ok(());
        };
        if st.users(ino, false) == 0 {
            st.making.remove(&ino);
        }
        match (node, st.what.get(&ino)) {
            (Some(id), Some(What::New)) => {
                st.what.insert(ino, What::Node(id));
                st.by_node.insert(id, ino);
            }
            (None, Some(What::New)) => {
                st.what.remove(&ino);
            }
            _ => {}
        }
        let version = node.and_then(|n| s.catalog.node(n)?.current_version().cloned());
        for h in st.handles.values_mut().filter(|h| h.ino == ino) {
            h.version = version.clone();
            h.started = s.head().0;
        }
        drop(st);
        let size = f.file.lock().expect("staging").size();
        self.drop_file(&f.id, size);
        Ok(())
    }

    /// The same for staging files whose contents went on in another one.
    fn settle_left(&self) {
        let Ok(s) = self.session() else { return };
        let left = self.state().left.clone();
        for (id, row, ino) in left {
            let folder = Id::parse_hex(&row.folder).unwrap_or(Id::ZERO);
            let node = match row.tag.as_ref().and_then(|t| self.vault.carried(t)) {
                Some(Carried::Done(version)) => match published(&s, folder, version) {
                    Some((id, revision)) => Some((id, revision)),
                    None => continue,
                },
                Some(Carried::Canceled) | None => None,
                Some(_) => continue,
            };
            let mut st = self.state();
            st.left.retain(|l| l.0 != id);
            let mut kept = None;
            if let (Some((node, _)), Some(What::New)) = (node, st.what.get(&ino)) {
                st.what.insert(ino, What::Node(node));
                st.by_node.insert(node, ino);
                if let Some(f) = st.staged.get_mut(&ino) {
                    f.row.node = Some(node.hex());
                    kept = Some((f.id.clone(), f.row.clone()));
                }
            }
            drop(st);
            if let Some((id, row)) = kept {
                let _ = self.put(&id, &row);
            }
            let path = self.staging.lock().expect("staging").path(&id);
            let size = Sealed::open(&path, &row.key, false).map_or(0, |f| f.size());
            self.drop_file(&id, size);
        }
    }

    // -- The mount -----------------------------------------------------------

    /// Shows the vault in an empty folder of the user. `program` and
    /// `runtime` are for the helper; see [`helper::attach`].
    pub fn mount(
        self: &Arc<Self>,
        dir: &Path,
        program: &Path,
        runtime: &Path,
        read_only: bool,
    ) -> Result<(), String> {
        let mut mounted = self.mounted.lock().expect("mounted");
        if let Some(a) = mounted.as_ref().filter(|a| helper::is_ours(&a.dir)) {
            return Err(format!("the vault is mounted at {}", a.dir.display()));
        }
        helper::clean_dead(dir)?;
        fit(dir)?;
        let (fd, attached) = helper::attach(dir, program, runtime, read_only)?;
        if let Err(e) = fs::serve(self.clone(), fd) {
            let _ = helper::detach(dir);
            return Err(format!("the mount did not start: {e}"));
        }
        *mounted = Some(attached);
        // A lock that came meanwhile saw no mount.
        if self.closed.load(Ordering::SeqCst) {
            let a = mounted.take().expect("just mounted");
            let _ = helper::detach(&a.dir);
            return Err("the device was locked meanwhile".into());
        }
        Ok(())
    }

    /// Ends the mount. What programs wrote and did not close counts as
    /// closed from here on, and its upload goes on while the vault is open.
    pub fn unmount(&self) -> Result<(), String> {
        let attached = self.mounted.lock().expect("mounted").take();
        let Some(a) = attached else { return Ok(()) };
        let done = match helper::is_ours(&a.dir) {
            true => helper::detach(&a.dir),
            false => Ok(()),
        };
        let mut st = self.state();
        st.handles.clear();
        st.lists.clear();
        done
    }

    /// Refuses every request from now on, then ends the mount. The staging
    /// files stay, sealed, for the next unlock.
    pub fn close(&self) -> Result<(), String> {
        self.closed.store(true, Ordering::SeqCst);
        let done = self.unmount();
        let rows: Vec<(String, Row)> = {
            let st = self.state();
            let kept = st.staged.values().filter(|f| !f.unlinked);
            kept.map(|f| (f.id.clone(), f.row.clone())).collect()
        };
        for (id, row) in rows {
            let _ = self.put(&id, &row);
        }
        done
    }

    /// The free and the whole space that programs are told of.
    pub(crate) fn space(&self) -> (u64, u64) {
        let (free, all) = self.vault.space().unwrap_or((1 << 50, 1 << 50));
        let waiting = self.waiting.load(Ordering::SeqCst);
        (free.saturating_sub(waiting), all)
    }
}

/// Whether two staging files belong to the same file of the vault.
fn same_place(a: &Row, b: &Row) -> bool {
    match (&a.node, &b.node) {
        (Some(a), Some(b)) => a == b,
        _ => (&a.folder, &a.name) == (&b.folder, &b.name),
    }
}

/// The node that got a version, and the revision that did it.
fn published(s: &Session, folder: Id, version: Id) -> Option<(Id, u64)> {
    let has = |n: &Node| {
        let v = n.versions.iter().find(|v| v.version_id == version)?;
        Some((n.id, v.revision))
    };
    let near = s.catalog.children(folder).into_iter().find_map(has);
    near.or_else(|| s.catalog.nodes.values().find_map(|n| has(n)))
}

/// An empty folder that belongs to the user.
fn fit(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let say = |e: std::io::Error| format!("{}: {e}", dir.display());
    let m = std::fs::symlink_metadata(dir).map_err(say)?;
    if !m.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    if m.uid() != rustix::process::getuid().as_raw() {
        return Err(format!("{} belongs to another user", dir.display()));
    }
    if std::fs::read_dir(dir).map_err(say)?.next().is_some() {
        return Err(format!(
            "{} is not empty; the mount would hide what is there",
            dir.display()
        ));
    }
    Ok(())
}
