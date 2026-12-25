//! An open vault in memory for the tests of the local files. Its transfers
//! run at once, or wait until a test lets them go.
#![allow(dead_code)]

#[path = "../../../drive-client/tests/common/mod.rs"]
pub mod store;
#[path = "../common/mod.rs"]
mod wait;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use drive_archive::catalog::{Node, NodeKind};
use drive_archive::model::{OpKind, Operation};
use drive_archive::{ArchiveError, ErrorKind, Id};
use drive_client::pairing::{PairingKeys, PAIRABLE};
use drive_client::{view, Session, StagedVersion};
use drive_files::sealed::Sealed;
use drive_files::vault::Result;
use drive_files::{Carried, On, Upload, Vault};

pub use store::Shared;
use wait::lasts;
#[allow(unused_imports)]
pub use wait::until;

type Print = Option<(u64, u64, i64)>;

/// The daemon compares the same before it publishes.
fn print(u: &Upload) -> Print {
    let i = drive_system::disk::identity(&u.source).ok()?;
    Some((i.number, i.size, i.modified_ns))
}

pub struct Memory {
    pub session: Mutex<Session>,
    pub jobs: Mutex<BTreeMap<String, (Upload, Carried)>>,
    /// What each source was when it was queued.
    prints: Mutex<BTreeMap<String, Print>>,
    /// Transfers stay on their way until `let_go`.
    pub hold: AtomicBool,
    /// Transfers are being published: nobody cancels them.
    pub publishing: AtomicBool,
    /// A cancel is there for others this long before it returns.
    pub slow_cancel: AtomicBool,
    pub offline: AtomicBool,
    pub room: Mutex<Option<u64>>,
}

impl Memory {
    pub fn new(session: Session) -> Arc<Self> {
        Arc::new(Self {
            session: Mutex::new(session),
            jobs: Mutex::default(),
            prints: Mutex::default(),
            hold: AtomicBool::new(false),
            publishing: AtomicBool::new(false),
            slow_cancel: AtomicBool::new(false),
            offline: AtomicBool::new(false),
            room: Mutex::new(None),
        })
    }

    pub fn set_hold(&self, on: bool) {
        self.hold.store(on, Ordering::SeqCst);
    }

    pub fn root(&self) -> Id {
        self.session.lock().unwrap().state.root()
    }

    fn contents(u: &Upload) -> Vec<u8> {
        match &u.sealed {
            Some(key) => {
                let f = Sealed::open(&u.source, key, false).unwrap();
                let mut out = vec![0; f.size() as usize];
                assert_eq!(f.read_at(&mut out, 0).unwrap(), out.len());
                out
            }
            None => std::fs::read(&u.source).unwrap(),
        }
    }

    fn publish(s: &mut Session, u: &Upload, staged: &StagedVersion) -> Result<()> {
        view::commit_all(s, std::slice::from_ref(staged), |s| {
            let started = match u.on {
                On::Top { started } => started,
                On::Exactly(over) => return exactly(s, u, staged, over),
            };
            let there = s.child(u.folder, &u.name);
            let have = view::siblings(s, u.folder).into_iter().map(|x| x.0);
            let beside = there.and_then(|id| s.conflict_name(id, started, &have.collect()));
            let mut op = match there {
                Some(id) if beside.is_none() => Operation::new(OpKind::AddVersion, id),
                _ => {
                    let mut op = Operation::new(OpKind::CreateFile, Id::random());
                    op.parent_id = Some(u.folder);
                    op.name = Some(beside.unwrap_or(u.name.clone()).into_bytes());
                    op
                }
            };
            op.version_id = Some(staged.version_id);
            op.manifest_digest = Some(staged.manifest_digest);
            Ok(vec![op])
        })
        .map(|_| ())
    }

    fn run(&self, u: &Upload) -> Carried {
        if print(u) != self.prints.lock().unwrap()[&u.tag] {
            return Carried::Waiting("source changed".into());
        }
        let data = Self::contents(u);
        assert_eq!(data.len() as u64, u.size);
        let mut s = self.session.lock().unwrap();
        s.reload().unwrap();
        let staged = s.stage_bytes(&data, 5, &u.name).unwrap();
        match Self::publish(&mut s, u, &staged) {
            Ok(()) => Carried::Done(staged.version_id),
            Err(e) if matches!(u.on, On::Exactly(_)) => Carried::Failed(e.message),
            Err(e) => Carried::Waiting(e.message),
        }
    }

    /// Finishes what was held.
    pub fn let_go(&self) {
        self.set_hold(false);
        self.publishing.store(false, Ordering::SeqCst);
        let open: Vec<_> = {
            let jobs = self.jobs.lock().unwrap();
            let moving = jobs.values().filter(|(_, c)| *c == Carried::Moving);
            moving.map(|(u, _)| u.clone()).collect()
        };
        for u in open {
            let done = self.run(&u);
            self.jobs.lock().unwrap().get_mut(&u.tag).unwrap().1 = done;
        }
    }

    /// Every live file with its path, its contents and its version count.
    pub fn files(&self) -> BTreeMap<String, (Vec<u8>, usize)> {
        let mut s = self.session.lock().unwrap();
        s.reload().unwrap();
        let live = |n: &&Arc<Node>| {
            n.kind == NodeKind::File && !s.catalog.in_trash(n.id) && !n.purged && !n.is_system()
        };
        let area = s.catalog.system_area();
        s.catalog
            .nodes
            .values()
            .filter(live)
            .filter(|n| !area.contains(&n.id))
            .map(|n| {
                let v = n.current_version().unwrap();
                let reader = drive_files::reader::Reader::default();
                let data = reader.read(&s, v, 0, u64::MAX).unwrap();
                (s.catalog.display_path(n.id), (data, n.versions.len()))
            })
            .collect()
    }

    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        self.files().remove(path).map(|f| f.0)
    }
}

impl Vault for Memory {
    fn session(&self) -> Result<Arc<Session>> {
        Ok(Arc::new(self.session.lock().unwrap().clone()))
    }
    fn change(&self, f: &mut dyn FnMut(&mut Session) -> Result<()>) -> Result<()> {
        if !self.online() {
            return Err(ArchiveError::new(ErrorKind::Access, "away"));
        }
        let mut s = self.session.lock().unwrap();
        s.reload()?;
        f(&mut s)
    }
    fn online(&self) -> bool {
        !self.offline.load(Ordering::SeqCst)
    }
    fn space(&self) -> Option<(u64, u64)> {
        self.room.lock().unwrap().map(|r| (r, 1 << 40))
    }
    fn key(&self) -> Result<[u8; 32]> {
        Ok([7; 32])
    }
    fn upload(&self, u: &Upload) -> Result<()> {
        if self.jobs.lock().unwrap().contains_key(&u.tag) {
            return Ok(());
        }
        let now = print(u);
        self.prints.lock().unwrap().insert(u.tag.clone(), now);
        let state = match self.hold.load(Ordering::SeqCst) || !self.online() {
            true => Carried::Moving,
            false => self.run(u),
        };
        let mut jobs = self.jobs.lock().unwrap();
        jobs.insert(u.tag.clone(), (u.clone(), state));
        Ok(())
    }
    fn carried(&self, tag: &str) -> Option<Carried> {
        self.jobs.lock().unwrap().get(tag).map(|j| j.1.clone())
    }
    fn cancel(&self, tag: &str) -> Result<()> {
        if self.publishing.load(Ordering::SeqCst) {
            return Err(ArchiveError::invalid("it is being published"));
        }
        match self.jobs.lock().unwrap().get_mut(tag) {
            Some((_, Carried::Done(_))) => return Err(ArchiveError::invalid("it is done")),
            Some((_, c)) => *c = Carried::Canceled,
            None => return Ok(()),
        }
        if self.slow_cancel.load(Ordering::SeqCst) {
            lasts(std::time::Duration::from_millis(300));
        }
        Ok(())
    }
}

/// What `On::Exactly` asks for; the daemon has its own copy of this rule.
fn exactly(
    s: &Session,
    u: &Upload,
    staged: &StagedVersion,
    over: Option<(Id, Id)>,
) -> Result<Vec<Operation>> {
    let mut op = match over {
        Some((id, version)) => {
            let n = s.catalog.node(id);
            let now = n.and_then(|n| n.current_version()).map(|v| v.version_id);
            if now != Some(version) || s.catalog.in_trash(id) {
                return Err(ArchiveError::invalid("the file changed in the vault"));
            }
            Operation::new(OpKind::AddVersion, id)
        }
        None => {
            view::destination(s, u.folder)?;
            s.check_name(u.folder, u.name.as_bytes(), None, &[])?;
            let mut op = Operation::new(OpKind::CreateFile, Id::random());
            op.parent_id = Some(u.folder);
            op.name = Some(u.name.clone().into_bytes());
            op
        }
    };
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    Ok(vec![op])
}

/// A vault with small segments and `n` devices that hold it.
pub fn devices(n: usize) -> (Shared, Vec<Session>) {
    let (store, mut a, _) = store::vault();
    let mut all = Vec::new();
    for _ in 1..n {
        let keys = PairingKeys::generate();
        all.push(store::open(
            &store,
            store::pair(&store, &mut a, &keys, PAIRABLE),
        ));
    }
    all.insert(0, a);
    for s in &mut all {
        s.segment_bytes = 256 << 10;
        s.window_bytes = 64 << 10;
        s.reload().unwrap();
    }
    (store, all)
}
