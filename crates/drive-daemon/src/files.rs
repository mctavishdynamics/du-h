//! The vault as local files, for `drive-files`: this module gives an open
//! vault its session, its changes and the transfers of the journal, keeps
//! the setting of the mount for each vault, and ends all of it on lock.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use drive_archive::catalog::NodeKind;
use drive_archive::model::{caps, OpKind, Operation};
use drive_archive::{ArchiveError, ErrorKind, Id};
use drive_client::{view, Session};
use drive_files::mount::Desk;
use drive_files::sealed::Sealed;
use drive_files::sync::runner::{Answer, Runner};
use drive_files::sync::{self, Conf};
use drive_files::{helper, Carried, On, Upload, Vault};
use drive_system::private::At;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::batch::Collision;
use crate::daemon::Daemon;
use crate::journal::{Fingerprint, Job, Journal, Meta};
use crate::paths::{write_private, Paths};

/// How often the free space and the history are asked for while a mount or
/// a staging file needs them.
const LOOK: Duration = Duration::from_secs(30);
/// How many ended jobs are looked through for those of staging files.
const ENDED: usize = 5000;
/// The next try after a mount that failed by itself.
const AGAIN: Duration = Duration::from_secs(60);

const READS_ONLY: &str = "you may only read this shared folder, and a synchronization would also \
     change it. Mount it to have its files in a folder of this computer";

/// Which part of the local files made a job, inside its sealed metadata.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Origin {
    /// The name of the request; see `drive_files::Upload`.
    pub tag: String,
    /// The key of a source that is a sealed staging file.
    #[serde(default)]
    pub sealed: Option<String>,
    /// What has to be at the place when it is published.
    #[serde(default)]
    pub exact: Option<Exact>,
}

/// Nothing with this name, or a file with this version.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Exact {
    pub over: Option<(String, String)>,
}

impl Exact {
    /// The folder and the file, when it is as it has to be.
    pub(crate) fn place(&self, s: &Session, meta: &Meta) -> Result<(Id, Option<Id>), String> {
        let other = |_| "the file changed in the vault meanwhile; its folder is compared again";
        let id = |hex: &str| Id::parse_hex(hex).map_err(other);
        let Some((file, version)) = &self.over else {
            let folder = id(meta.folder.as_deref().unwrap_or_default())?;
            drive_client::view::destination(s, folder).map_err(|e| e.message)?;
            s.check_name(folder, meta.name.as_bytes(), None, &[])
                .map_err(|e| e.message)?;
            return Ok((folder, None));
        };
        let file = id(file)?;
        let node = s.catalog.node(file).filter(|n| {
            let now = n.current_version().map(|v| v.version_id.hex());
            !n.purged && !s.catalog.in_trash(file) && now.as_ref() == Some(version)
        });
        let node = node.ok_or_else(|| other(ArchiveError::invalid("")))?;
        Ok((node.parent, Some(file)))
    }
}

/// The setting of a mount: it comes back after each unlock.
#[derive(Clone, Serialize, Deserialize)]
struct Mounting {
    dir: PathBuf,
}

/// What the daemon holds of one vault while it is unlocked.
struct Open {
    desk: Option<Arc<Desk>>,
    /// The synchronizations that run, by their identifier.
    syncs: HashMap<String, Runner>,
    /// The jobs that this module made, by their tag.
    jobs: HashMap<String, i64>,
    space: Option<(u64, u64)>,
    looked: Option<Instant>,
    /// Why the mount did not come back, and when it is tried again.
    problem: Option<(String, Instant)>,
}

/// By the identifier of the vault.
#[derive(Default)]
pub(crate) struct Files(Mutex<HashMap<String, Open>>);

fn home(paths: &Paths, vault: &str) -> PathBuf {
    paths.files().join(vault)
}

fn setting(paths: &Paths, vault: &str) -> PathBuf {
    home(paths, vault).join("mount.json")
}

fn mounting(paths: &Paths, vault: &str) -> Option<Mounting> {
    serde_json::from_slice(&fs::read(setting(paths, vault)).ok()?).ok()
}

fn sync_list(paths: &Paths, vault: &str) -> PathBuf {
    home(paths, vault).join("syncs.json")
}

/// The synchronizations of a vault. A list that cannot be read is an error:
/// an empty one would lose them.
fn syncs(paths: &Paths, vault: &str) -> Result<Vec<Conf>, String> {
    let path = sync_list(paths, vault);
    match fs::read(&path) {
        Ok(text) => serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The vaults that have files here, whether they are open or not.
fn vaults_with_files(paths: &Paths) -> Vec<String> {
    let all = fs::read_dir(paths.files()).into_iter().flatten().flatten();
    all.filter_map(|e| e.file_name().into_string().ok())
        .collect()
}

/// One folder is in or around the other.
fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// The trash of the desktop of this user.
fn trash() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).map(PathBuf::from);
    let data = set("XDG_DATA_HOME").filter(|p| p.is_absolute());
    let data = data.or_else(|| Some(set("HOME")?.join(".local/share")))?;
    Some(data.join("Trash"))
}

/// Detaches mounts that a crash left dead.
pub(crate) fn clean(paths: &Paths) {
    for e in fs::read_dir(paths.files()).into_iter().flatten().flatten() {
        let Some(vault) = e.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if let Some(m) = mounting(paths, &vault) {
            if let Err(e) = helper::clean_dead(&m.dir) {
                eprintln!("the dead mount at {} stays: {e}", m.dir.display());
            }
        }
    }
}

impl Meta {
    /// Whether the source is an encrypted staging file, which nothing but
    /// `Source` can read.
    pub(crate) fn is_sealed(&self) -> bool {
        self.origin.as_ref().is_some_and(|o| o.sealed.is_some())
    }
}

/// The contents of an upload: a file of the person, or a staging file.
pub(crate) enum Source {
    Plain(fs::File),
    Sealed(Sealed),
}

impl Source {
    pub(crate) fn open(meta: &Meta) -> io::Result<Self> {
        let path = Path::new(&meta.source);
        let sealed = meta.origin.as_ref().and_then(|o| o.sealed.as_ref());
        let Some(key) = sealed else {
            return fs::File::open(path).map(Self::Plain);
        };
        let mut raw = [0; 32];
        hex::decode_to_slice(key, &mut raw).map_err(io::Error::other)?;
        Sealed::open(path, &raw, false).map(Self::Sealed)
    }

    pub(crate) fn read_exact_at(&self, buf: &mut [u8], at: u64) -> io::Result<()> {
        match self {
            Self::Plain(f) => f.read_all_at(buf, at),
            Self::Sealed(s) if s.read_at(buf, at)? == buf.len() => Ok(()),
            Self::Sealed(_) => Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }
}

/// One vault of the daemon, as `drive-files` asks for it.
struct Held {
    daemon: Weak<Daemon>,
    vault: String,
}

impl Held {
    fn daemon(&self) -> Result<Arc<Daemon>, ArchiveError> {
        let d = self.daemon.upgrade();
        d.filter(|d| d.vault_id().as_ref() == Some(&self.vault))
            .ok_or_else(|| ArchiveError::invalid(crate::held::LOCKED))
    }
}

fn unavailable(why: String) -> ArchiveError {
    if why == crate::held::AWAY {
        ArchiveError::new(ErrorKind::Access, why)
    } else {
        ArchiveError::invalid(why)
    }
}

impl Vault for Held {
    fn session(&self) -> Result<Arc<Session>, ArchiveError> {
        self.daemon()?.last().map_err(unavailable)
    }

    fn change(
        &self,
        f: &mut dyn FnMut(&mut Session) -> Result<(), ArchiveError>,
    ) -> Result<(), ArchiveError> {
        self.daemon()?.changing(f)
    }

    fn online(&self) -> bool {
        self.daemon()
            .is_ok_and(|d| d.has_session() && !d.away.load(Ordering::SeqCst))
    }

    fn space(&self) -> Option<(u64, u64)> {
        let d = self.daemon().ok()?;
        d.files.with(&self.vault, |o| o.space)?
    }

    fn key(&self) -> Result<[u8; 32], ArchiveError> {
        use age::secrecy::ExposeSecret;
        let key = self.daemon()?.read_keys(|k| k.journal_key());
        let key = key.map_err(unavailable)?;
        let secret = key.secret();
        Ok(drive_files::seal::key_from(
            secret.expose_secret().as_bytes(),
        ))
    }

    fn upload(&self, u: &Upload) -> Result<(), ArchiveError> {
        let d = self.daemon()?;
        if d.files.job(&self.vault, &u.tag).is_some() {
            return Ok(());
        }
        let dest = d
            .last()
            .map_err(unavailable)?
            .catalog
            .display_path(u.folder);
        let (started, exact) = match u.on {
            On::Top { started } => (Some(started), None),
            On::Exactly(over) => {
                let over = over.map(|(id, v)| (id.hex(), v.hex()));
                (None, Some(Exact { over }))
            }
        };
        let meta = Meta {
            source: u.source.display().to_string(),
            dest,
            name: u.name.clone(),
            fingerprint: Fingerprint::of(&u.source)
                .map_err(|e| ArchiveError::invalid(e.to_string()))?,
            revision: 0,
            folder: Some(u.folder.hex()),
            collision: Collision::Version,
            started,
            beside: None,
            alike: Vec::new(),
            mapped: None,
            moved_from: None,
            origin: Some(Origin {
                tag: u.tag.clone(),
                sealed: u.sealed.map(hex::encode),
                exact,
            }),
        };
        d.queue_again(&meta, u.size).map_err(unavailable)?;
        Ok(())
    }

    fn carried(&self, tag: &str) -> Option<Carried> {
        let d = self.daemon().ok()?;
        let id = d.files.job(&self.vault, tag)?;
        let job = d.journal().job(id).ok()??;
        Some(match job.state.as_str() {
            "complete" => Carried::Done(job.version_id?),
            "canceled" => Carried::Canceled,
            "failed" => Carried::Failed(job.reason),
            "blocked" => Carried::Waiting(job.reason),
            _ => Carried::Moving,
        })
    }

    fn cancel(&self, tag: &str) -> Result<(), ArchiveError> {
        let d = self.daemon()?;
        let Some(id) = d.files.job(&self.vault, tag) else {
            return Ok(());
        };
        let job = d.find_job(id).map_err(unavailable)?;
        match job.state.as_str() {
            "canceled" => Ok(()),
            // Nothing was sent to the history, so nothing can come of it.
            "failed" if !job.commit_sent => Ok(()),
            _ => d.cancel(id).map(|_| ()).map_err(unavailable),
        }
    }
}

impl Files {
    fn with<T>(&self, vault: &str, f: impl FnOnce(&mut Open) -> T) -> Option<T> {
        self.0.lock().expect("files").get_mut(vault).map(f)
    }

    fn job(&self, vault: &str, tag: &str) -> Option<i64> {
        self.with(vault, |o| o.jobs.get(tag).copied())?
    }

    fn desk(&self, vault: &str) -> Option<Arc<Desk>> {
        self.with(vault, |o| o.desk.clone())?
    }
}

impl Daemon {
    /// Queues an upload that the local files made, for the first time or
    /// again. The newest job of a tag is the one that counts.
    pub(crate) fn queue_again(&self, meta: &Meta, size: u64) -> Result<i64, String> {
        let sealed = Journal::seal(&self.read_keys(|k| k.journal_key())?, meta);
        // The one lock for both, so that the job is never there without its
        // tag.
        let vault = self.vault_id().unwrap_or_default();
        let mut files = self.files.0.lock().expect("files");
        let id = self.journal().add_uploads(&[(sealed, size)], None)?[0];
        if let (Some(o), Some(origin)) = (files.get_mut(&vault), &meta.origin) {
            o.jobs.insert(origin.tag.clone(), id);
        }
        drop(files);
        self.wake();
        Ok(id)
    }

    /// Starts an upload of the local files again: its staging file is still
    /// there, or it is over.
    pub(crate) fn restart_own(&self, job: &Job, meta: &Meta) -> Result<Value, String> {
        if job.state == "canceled" || !Path::new(&meta.source).exists() {
            return Err(
                "this upload was given up; save the file again in the mounted folder".into(),
            );
        }
        if job.state == "blocked" {
            return self.resume(Some(job.id));
        }
        Ok(json!({ "job": self.queue_again(meta, job.size)? }))
    }

    /// Opens what the local files of the present vault need, once after each
    /// unlock.
    fn open_files(self: &Arc<Self>, vault: &str) -> Result<(), String> {
        if self.files.0.lock().expect("files").contains_key(vault) {
            return Ok(());
        }
        let era = self.era();
        let mut jobs = HashMap::new();
        let list: Vec<Job> = self.journal().jobs(ENDED, None)?;
        // In the order of their numbers: the newest of a tag stays.
        for job in list.iter().filter(|j| j.direction == "upload") {
            if let Some(o) = self.meta(job).ok().and_then(|m| m.origin.clone()) {
                jobs.insert(o.tag, job.id);
            }
        }
        let mut files = self.files.0.lock().expect("files");
        if !self.is_still(&era) {
            return Err(crate::held::LOCKED.into());
        }
        files.entry(vault.into()).or_insert(Open {
            desk: None,
            syncs: HashMap::new(),
            jobs,
            space: None,
            looked: None,
            problem: None,
        });
        Ok(())
    }

    fn desk(self: &Arc<Self>, vault: &str) -> Result<Arc<Desk>, String> {
        self.open_files(vault)?;
        let mut files = self.files.0.lock().expect("files");
        let o = files.get_mut(vault).ok_or(crate::held::LOCKED)?;
        if let Some(d) = &o.desk {
            return Ok(d.clone());
        }
        let held = Held {
            daemon: Arc::downgrade(self),
            vault: vault.into(),
        };
        let desk = Desk::open(Arc::new(held), &home(&self.paths, vault))?;
        o.desk = Some(desk.clone());
        Ok(desk)
    }

    /// The work of the local files that is due, beside the scheduler.
    pub(crate) fn files_due(self: &Arc<Self>) {
        let Some(vault) = self.vault_id().filter(|_| self.has_session()) else {
            return;
        };
        let dir = home(&self.paths, &vault);
        let mounts = setting(&self.paths, &vault).exists() || Desk::has_work(&dir);
        if !mounts && !sync_list(&self.paths, &vault).exists() {
            return;
        }
        self.beside("files", move |d| {
            if let Err(e) = d.serve_files(&vault) {
                if !d.is_locked() {
                    eprintln!("the local files: {e}");
                }
            }
            crate::hooks::done("files");
        });
    }

    fn serve_files(self: &Arc<Self>, vault: &str) -> Result<(), String> {
        self.open_files(vault)?;
        self.look_around(vault);
        self.start_syncs(vault)?;
        if !setting(&self.paths, vault).exists() && !Desk::has_work(&home(&self.paths, vault)) {
            return Ok(());
        }
        let desk = self.desk(vault)?;
        let wanted = mounting(&self.paths, vault).filter(|_| desk.dir().is_none());
        if let Some(m) = wanted {
            let due = |o: &mut Open| o.problem.as_ref().is_none_or(|p| p.1 <= Instant::now());
            if self.files.with(vault, due) == Some(true) {
                let done = desk.mount(&m.dir, &program(), &self.paths.runtime, !self.may_put());
                let problem = done.err().map(|e| (e, Instant::now() + AGAIN));
                self.files.with(vault, |o| o.problem = problem);
                self.bell().ring();
            }
        }
        desk.tick();
        Ok(())
    }

    /// Asks for the free space, and for changes of other devices, which a
    /// mount shows without any window.
    fn look_around(&self, vault: &str) {
        let due = |o: &mut Open| {
            let due = o.looked.is_none_or(|t| t.elapsed() > LOOK);
            if due {
                o.looked = Some(Instant::now());
            }
            due
        };
        if self.files.with(vault, due) != Some(true) || self.fresh().is_err() {
            return;
        }
        let usage = self.last().and_then(|s| {
            let r = self.device_remote()?;
            r.usage(s.state.vault()).map_err(|e| e.message)
        });
        if let Ok(u) = usage {
            let free = u.quota_bytes.saturating_sub(u.used_bytes);
            self.files
                .with(vault, |o| o.space = Some((free, u.quota_bytes)));
        }
    }

    /// Shows the vault in a folder, now and after each unlock.
    pub fn mount(self: &Arc<Self>, dir: &Path) -> Result<Value, String> {
        let vault = self.vault_id().ok_or(crate::held::NO_VAULT)?;
        self.last()?;
        self.told(&vault)?;
        let desk = self.desk(&vault)?;
        if !dir.is_absolute() {
            return Err(format!("{} is no full path of a folder", dir.display()));
        }
        helper::clean_dead(dir)?;
        let made = !dir.exists();
        if made {
            fs::create_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let done = (|| {
            let dir =
                drive_system::place::real(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            self.apart(&dir, &vault)?;
            if self.files.with(&vault, |o| o.space.is_none()) == Some(true) {
                self.files.with(&vault, |o| o.looked = None);
                self.look_around(&vault);
            }
            desk.mount(&dir, &program(), &self.paths.runtime, !self.may_put())?;
            let text = serde_json::to_vec(&Mounting { dir: dir.clone() });
            write_private(&setting(&self.paths, &vault), &text.expect("a setting"))?;
            Ok(dir)
        })();
        match done {
            Ok(dir) => {
                self.files.with(&vault, |o| o.problem = None);
                self.wake();
                Ok(json!({ "dir": dir }))
            }
            Err(e) => {
                if made {
                    let _ = fs::remove_dir(dir);
                }
                Err(e)
            }
        }
    }

    /// Ends the mount and forgets its folder. What was written there still
    /// goes into the vault.
    pub fn unmount(self: &Arc<Self>) -> Result<Value, String> {
        let vault = self.vault_id().ok_or(crate::held::NO_VAULT)?;
        let known = mounting(&self.paths, &vault).ok_or("the vault is not mounted")?;
        let _ = fs::remove_file(setting(&self.paths, &vault));
        let desk = self.files.desk(&vault);
        if let Some(d) = &desk {
            d.unmount()?;
        }
        self.files.with(&vault, |o| o.problem = None);
        self.wake();
        let staged = desk.map_or(0, |d| d.staged());
        Ok(json!({ "dir": known.dir, "staged": staged }))
    }

    /// Whether a folder may be mounted or synchronized: it is not in or around
    /// the files of the daemon, the trash, or another such folder.
    fn apart(self: &Arc<Self>, dir: &Path, vault: &str) -> Result<(), String> {
        let root = self.shares.parent();
        let root = root.as_ref().unwrap_or(self);
        // The files of a shared folder lie below those of the own vault.
        for own in [&root.paths.state, &root.paths.runtime] {
            if overlap(dir, &drive_system::place::real(own).unwrap_or(own.clone())) {
                return Err("this folder holds the files of the drive itself".into());
            }
        }
        // Every vault of this computer counts, also one that is locked.
        for d in self.family() {
            for v in vaults_with_files(&d.paths) {
                let other = syncs(&d.paths, &v)?;
                if let Some(c) = other.iter().find(|c| overlap(&c.root, dir)) {
                    let at = c.root.display();
                    return Err(format!(
                        "this folder is in or around {at}, which is synchronized"
                    ));
                }
                let mount = mounting(&d.paths, &v).filter(|_| v != vault);
                if let Some(m) = mount.filter(|m| overlap(&m.dir, dir)) {
                    let at = m.dir.display();
                    return Err(format!(
                        "this folder is in or around {at}, where another vault is mounted"
                    ));
                }
            }
        }
        Ok(())
    }

    /// The daemons of every vault of this computer, with this one.
    fn family(self: &Arc<Self>) -> Vec<Arc<Daemon>> {
        let root = self.shares.parent().unwrap_or_else(|| self.clone());
        let mut all = root.shares.daemons();
        all.push(root);
        all
    }

    /// Whether this device may put files into the vault: a person who may
    /// only read a shared folder may not.
    fn may_put(&self) -> bool {
        self.last()
            .is_ok_and(|s| view::has_caps(&s, caps::CONTRIBUTE))
    }

    /// What goes into a shared folder can be read by its owner. A mount and a
    /// synchronization upload by themselves, so the person knows it before.
    fn told(&self, vault: &str) -> Result<(), String> {
        match self.shares.parent() {
            Some(root) if self.may_put() => root.check_told(vault),
            _ => Ok(()),
        }
    }

    fn start_syncs(self: &Arc<Self>, vault: &str) -> Result<(), String> {
        for c in syncs(&self.paths, vault)?.into_iter().filter(|c| !c.paused) {
            let held = Held {
                daemon: Arc::downgrade(self),
                vault: vault.into(),
            };
            let mut files = self.files.0.lock().expect("files");
            let o = files.get_mut(vault).ok_or(crate::held::LOCKED)?;
            let dir = home(&self.paths, vault);
            // The state of the computer names those of a shared folder too.
            let above = self.shares.parent().map(|d| d.bell());
            let bells = [Some(self.bell()), above];
            let ring = move || bells.iter().flatten().for_each(|b| b.ring());
            o.syncs
                .entry(c.id.clone())
                .or_insert_with(|| Runner::start(Arc::new(held), c, &dir, trash(), ring));
        }
        Ok(())
    }

    /// Begins to keep a folder and one of the vault the same.
    pub fn sync_add(
        self: &Arc<Self>,
        dir: &Path,
        to: &str,
        ignore: Vec<String>,
    ) -> Result<Value, String> {
        if let Some(why) = drive_files::sync::missing_here() {
            return Err(why);
        }
        let vault = self.vault_id().ok_or(crate::held::NO_VAULT)?;
        self.last()?;
        if !self.may_put() {
            return Err(READS_ONLY.into());
        }
        self.told(&vault)?;
        self.open_files(&vault)?;
        let said = |e: io::Error| format!("{}: {e}", dir.display());
        if !dir.is_absolute() {
            return Err(format!("{} is no full path of a folder", dir.display()));
        }
        let root = drive_system::place::real(dir).map_err(said)?;
        if !root.is_dir() {
            return Err(format!("{} is not a folder", dir.display()));
        }
        self.apart(&root, &vault)?;
        if helper::touches_ours(&root)
            || mounting(&self.paths, &vault).is_some_and(|m| overlap(&m.dir, &root))
        {
            return Err("this folder is in or around the mounted vault".into());
        }
        let trash = trash().map(|t| drive_system::place::real(&t).unwrap_or(t));
        if trash.is_some_and(|t| overlap(&t, &root)) {
            return Err("this folder is in or around the trash".into());
        }
        let mut all = syncs(&self.paths, &vault)?;
        let folder = self.vault_folder(to, &all)?;
        let conf = Conf {
            id: Id::random().hex(),
            root,
            folder: folder.hex(),
            ignore,
            paused: false,
        };
        let held = Held {
            daemon: Arc::downgrade(self),
            vault: vault.clone(),
        };
        let dir = home(&self.paths, &vault);
        crate::paths::private_dir(&dir)?;
        sync::join_folder(&held, &conf, &dir)?;
        all.push(conf.clone());
        self.keep_syncs(&vault, &all)?;
        self.start_syncs(&vault)?;
        Ok(json!({ "sync": conf.id, "dir": conf.root }))
    }

    fn keep_syncs(&self, vault: &str, all: &[Conf]) -> Result<(), String> {
        let text = serde_json::to_vec(all).expect("a list");
        write_private(&sync_list(&self.paths, vault), &text)
    }

    /// The folder of the vault with this path, made when it is missing, and
    /// apart from every other one that is synchronized.
    fn vault_folder(&self, path: &str, all: &[Conf]) -> Result<Id, String> {
        let names: Vec<&str> = path.split('/').filter(|n| !n.is_empty()).collect();
        let others: Vec<Id> = all
            .iter()
            .filter_map(|c| Id::parse_hex(&c.folder).ok())
            .collect();
        self.changing(|s| {
            let mut at = s.state.root();
            let mut new = Vec::new();
            let mut ops = Vec::new();
            for name in names {
                let there = s.child(at, name).filter(|_| new.is_empty());
                if let Some(id) = there {
                    if s.catalog
                        .node(id)
                        .is_none_or(|n| n.kind != NodeKind::Folder)
                    {
                        return Err(ArchiveError::invalid(format!("{name} is not a folder")));
                    }
                    at = id;
                    continue;
                }
                if new.is_empty() {
                    s.check_name(at, name.as_bytes(), None, &[])?;
                }
                drive_archive::names::validate(name.as_bytes())?;
                let id = Id::random();
                let mut op = Operation::new(OpKind::CreateFolder, id);
                op.parent_id = Some(at);
                op.name = Some(name.as_bytes().to_vec());
                ops.push(op);
                new.push(id);
                at = id;
            }
            // A new folder can only lie in another one, not around it.
            let last = ops.first().and_then(|o| o.parent_id).unwrap_or(at);
            drive_client::view::destination(s, last)?;
            let near = |o: &Id| {
                s.catalog.is_ancestor_or_self(*o, last)
                    || (new.is_empty() && s.catalog.is_ancestor_or_self(at, *o))
            };
            if others.iter().any(near) {
                return Err(ArchiveError::invalid(
                    "this folder of the vault is in or around another one that is synchronized",
                ));
            }
            if !ops.is_empty() {
                s.commit(ops, &[])?;
            }
            Ok(at)
        })
        .map_err(|e: ArchiveError| e.message)
    }

    /// Finds a synchronization by its identifier or its local folder.
    fn sync_named(self: &Arc<Self>, what: &str) -> Result<(String, Vec<Conf>, usize), String> {
        let vault = self.vault_id().ok_or(crate::held::NO_VAULT)?;
        let all = syncs(&self.paths, &vault)?;
        let path = drive_system::place::real(what).unwrap_or_else(|_| what.into());
        let i = all
            .iter()
            .position(|c| c.id == what || c.root == path || c.root == Path::new(what))
            .ok_or_else(|| self.elsewhere(what, &path))?;
        Ok((vault, all, i))
    }

    /// Why a synchronization is not one of this vault. It stays with the vault
    /// that it was made for, and only that one changes it.
    fn elsewhere(self: &Arc<Self>, what: &str, path: &Path) -> String {
        for d in self.family() {
            let Some(vault) = d.vault_id().filter(|v| Some(v) != self.vault_id().as_ref()) else {
                continue;
            };
            let all = syncs(&d.paths, &vault).unwrap_or_default();
            if all.iter().any(|c| c.id == what || c.root == path) {
                return match d.shares.parent() {
                    Some(_) => format!(
                        "{what} is synchronized with the shared folder {vault}, and not with this vault"
                    ),
                    None => format!("{what} is synchronized with your own vault, and not with this shared folder"),
                };
            }
        }
        format!("{what} is not synchronized")
    }

    /// Ends the runner of a synchronization, without the lock of the list.
    fn stop_sync(&self, vault: &str, id: &str) {
        let runner = self.files.with(vault, |o| o.syncs.remove(id)).flatten();
        drop(runner);
    }

    pub fn sync_pause(self: &Arc<Self>, what: &str, on: bool) -> Result<Value, String> {
        let (vault, mut all, i) = self.sync_named(what)?;
        all[i].paused = on;
        self.keep_syncs(&vault, &all)?;
        if on {
            self.stop_sync(&vault, &all[i].id);
        } else if !self.is_locked() {
            self.open_files(&vault)?;
            self.start_syncs(&vault)?;
        }
        Ok(json!({ "dir": all[i].root, "paused": on }))
    }

    /// Ends a synchronization. The files of both sides stay.
    pub fn sync_remove(self: &Arc<Self>, what: &str) -> Result<Value, String> {
        let (vault, mut all, i) = self.sync_named(what)?;
        let gone = all.remove(i);
        self.keep_syncs(&vault, &all)?;
        self.stop_sync(&vault, &gone.id);
        sync::leave(&gone, &home(&self.paths, &vault));
        Ok(json!({ "dir": gone.root }))
    }

    /// Begins again with the folder that is there now, without any deletion.
    pub fn sync_rejoin(self: &Arc<Self>, what: &str) -> Result<Value, String> {
        let (vault, all, i) = self.sync_named(what)?;
        self.last()?;
        self.open_files(&vault)?;
        self.stop_sync(&vault, &all[i].id);
        let held = Held {
            daemon: Arc::downgrade(self),
            vault: vault.clone(),
        };
        sync::join_folder(&held, &all[i], &home(&self.paths, &vault))?;
        self.start_syncs(&vault)?;
        Ok(json!({ "dir": all[i].root }))
    }

    /// Answers a question about deletions: the one with this identifier, or
    /// the present one.
    pub fn sync_answer(
        self: &Arc<Self>,
        what: &str,
        answer: Answer,
        question: Option<&str>,
    ) -> Result<Value, String> {
        let (vault, all, i) = self.sync_named(what)?;
        let done = self.files.with(&vault, |o| {
            let r = o.syncs.get(&all[i].id)?;
            let now = r.report().question;
            let Some(now) = now else {
                return Some(Err("there is no question about deletions".to_string()));
            };
            let files = now.in_vault + now.here;
            let of = question.unwrap_or(&now.id).to_string();
            Some(r.answer(answer, &of).map(|()| files))
        });
        let files = done
            .flatten()
            .ok_or("this synchronization does not run now")??;
        Ok(json!({ "dir": all[i].root, "files": files }))
    }

    /// Every synchronization with its state, and with its notes on request.
    pub(crate) fn sync_states(&self, whole: bool) -> Result<Vec<Value>, String> {
        let Some(vault) = self.vault_id() else {
            return Ok(Vec::new());
        };
        let s = self.last().ok();
        let all = syncs(&self.paths, &vault)?.into_iter().map(|c| {
            let report = self
                .files
                .with(&vault, |o| o.syncs.get(&c.id).map(Runner::report))
                .flatten();
            let folder = Id::parse_hex(&c.folder).ok();
            let folder = s.as_ref().zip(folder).map(|(s, id)| s.catalog.display_path(id));
            let mut v = json!({
                "sync": c.id,
                "dir": c.root,
                // Nobody knows the name of the folder while it is locked.
                "folder": folder,
                "ignore": c.ignore,
                "state": if c.paused { "paused" } else if s.is_none() { "locked" } else { "working" },
            });
            if let Some(r) = report {
                v["state"] = json!(r.state);
                v["reason"] = json!(r.reason);
                v["files"] = json!(r.files);
                v["sending"] = json!(r.sending);
                v["question"] = json!(r.question);
                v["problems"] = json!(r.notes.len() + r.more_notes);
                if whole {
                    v["notes"] = json!(r.notes);
                    v["moreNotes"] = json!(r.more_notes);
                }
            }
            v
        });
        Ok(all.collect())
    }

    /// The mount as the status names it, and nothing without one.
    pub(crate) fn mount_state(&self) -> Value {
        let Some(vault) = self.vault_id() else {
            return Value::Null;
        };
        let desk = self.files.desk(&vault);
        let staged = desk.as_ref().map_or(0, |d| d.staged());
        let known = mounting(&self.paths, &vault);
        if known.is_none() && staged == 0 {
            return Value::Null;
        }
        let problem = self
            .files
            .with(&vault, |o| o.problem.as_ref().map(|p| p.0.clone()));
        json!({
            "dir": known.map(|m| m.dir),
            "mounted": desk.is_some_and(|d| d.dir().is_some()),
            "staged": staged,
            // Of a shared folder that this person may only read.
            "readOnly": !self.is_locked() && !self.may_put(),
            "problem": problem.flatten(),
        })
    }

    /// Ends every mount before the keys go, and says how many staging files
    /// wait for the next unlock.
    pub(crate) fn close_files(&self) -> usize {
        let open = std::mem::take(&mut *self.files.0.lock().expect("files"));
        let mut staged = 0;
        let (desks, syncs): (Vec<_>, Vec<_>) =
            open.into_values().map(|o| (o.desk, o.syncs)).unzip();
        drop(syncs); // Each ends after its present step.
        for desk in desks.into_iter().flatten() {
            staged += desk.staged();
            if let Err(e) = desk.close() {
                eprintln!("the mount refuses every request, but its folder stays: {e}");
            }
        }
        staged
    }
}

/// This program, also after an update replaced its file.
fn program() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_else(|_| "drive".into());
    let name = exe.to_string_lossy();
    PathBuf::from(name.strip_suffix(" (deleted)").unwrap_or(&name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_of_an_earlier_version_is_one_of_a_person() {
        let old = json!({
            "source": "/a", "dest": "/", "name": "a",
            "fingerprint": Fingerprint::default(), "revision": 3,
        });
        let m: Meta = serde_json::from_value(old).unwrap();
        assert_eq!(m.origin, None);
        let mut m = m;
        m.origin = Some(Origin {
            tag: "mount:1".into(),
            sealed: Some("00".into()),
            exact: Some(Exact::default()),
        });
        let again: Meta = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(again.origin, m.origin);
    }
}
