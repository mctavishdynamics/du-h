//! The daemon: it owns the keys, the journal and the transfers. A state
//! change of a job is visible only after the journal recorded it, and every
//! moving job resumes through reconciling after a restart.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use age::secrecy::SecretString;
use drive_archive::catalog::{Catalog, Node, NodeKind, VersionEntry};
use drive_archive::crypto::Identity;
use drive_archive::kit::Kit;
use drive_archive::model::{OpKind, Operation, SegmentRef, SegmentSecret};
use drive_archive::{ArchiveError, ErrorKind, Id};
use drive_client::view;
use drive_client::{seal_segment, Session, SourceHasher, StagedVersion};
use drive_remote::http::Meter;
use drive_remote::{Backoff, RemoteSource, RemoteStore, VaultStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::journal::{Expects, Fingerprint, Job, Journal, Meta, TERMINAL};
use crate::keystore::Unlocked;
use crate::paths::{write_private, Paths};
use crate::schedule::{Interactive, JobMeter, Limits, Line, MAX_JOBS, MAX_WORKERS, SLOWEST};

/// How the daemon reaches the service. The account session token is read
/// from its file on every use.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    pub service: String,
    pub token_file: PathBuf,
    pub vault: String,
}

/// Why a job stopped running.
#[derive(Debug)]
enum Stop {
    /// The service or the network failed; the job waits and retries.
    Network(String),
    /// A condition that needs a person.
    Blocked(String),
    /// A failure that retrying cannot fix.
    Failed(String),
    /// The user paused or canceled it, or the device locked.
    Interrupted,
}

impl From<ArchiveError> for Stop {
    fn from(e: ArchiveError) -> Self {
        match e.kind {
            ErrorKind::Access => Stop::Network(e.message),
            ErrorKind::Authentication => Stop::Blocked(format!("refused grant: {}", e.message)),
            _ if e.message.contains("quotaExceeded") => {
                Stop::Blocked(format!("exceeded quota: {}", e.message))
            }
            _ => Stop::Failed(e.message),
        }
    }
}

/// Test fault points of the daemon, in `DRIVE_DAEMON_FAULT`: `after-receipts=N`
/// exits after N receipts that this process recorded; `before-commit` and
/// `after-commit` exit around the commit of a version.
struct Faults {
    after_receipts: Option<u64>,
    points: Vec<String>,
    receipts: AtomicU64,
}

impl Faults {
    fn from_env() -> Self {
        let text = std::env::var("DRIVE_DAEMON_FAULT").unwrap_or_default();
        let mut f = Faults {
            after_receipts: None,
            points: Vec::new(),
            receipts: AtomicU64::new(0),
        };
        for p in text.split(',').filter(|p| !p.is_empty()) {
            match p.strip_prefix("after-receipts=") {
                Some(n) => f.after_receipts = n.parse().ok(),
                None => f.points.push(p.to_string()),
            }
        }
        f
    }

    fn point(&self, name: &str) {
        if self.points.iter().any(|p| p == name) {
            eprintln!("daemon fault point {name}: exiting");
            std::process::exit(87);
        }
    }

    fn receipt(&self) {
        let n = self.receipts.fetch_add(1, Ordering::SeqCst) + 1;
        if self.after_receipts == Some(n) {
            eprintln!("daemon fault point after {n} receipts: exiting");
            std::process::exit(87);
        }
    }
}

pub struct Daemon {
    pub paths: Paths,
    journal: Mutex<Journal>,
    keys: Mutex<Option<Unlocked>>,
    session: Mutex<Option<Session>>,
    wake: (Mutex<bool>, Condvar),
    segment_bytes: usize,
    /// The line that all transfers share, with the limits of the user.
    line: Arc<Line>,
    /// The jobs that run now, each with its meter.
    running: Mutex<HashMap<i64, Arc<JobMeter>>>,
    /// Failed attempts of waiting jobs and the time of the next one.
    retry: Mutex<HashMap<i64, (u32, Instant)>>,
    /// The service did not answer the last time.
    down: AtomicBool,
    /// The account session that open stores read before each request.
    token: Arc<Mutex<String>>,
    faults: Faults,
    /// The pairing that this new device asked for, until it ends.
    pairing: Mutex<Option<PendingPairing>>,
    /// Takes processing jobs when idle: the headless client.
    pub worker: std::sync::atomic::AtomicBool,
    /// Take every job as a headless worker does, until none is left; see
    /// `streaming_copies`.
    pub(crate) catching_up: AtomicBool,
    /// A processing job runs beside the scheduler.
    pub(crate) working: AtomicBool,
    /// When this client next looks for jobs that it made itself.
    pub(crate) own_work: Mutex<Instant>,
    /// Uploaded videos that are still here, by version.
    pub(crate) sources: Mutex<HashMap<Id, PathBuf>>,
    /// The local search index, in memory only, dropped on lock.
    search: Mutex<Option<drive_client::search::SearchIndex>>,
    /// Opened manifests for the views of a window, dropped on lock.
    views: Mutex<drive_client::view::Views>,
    /// The sign-in that waits for the browser, or how the last one went.
    sign_in: Mutex<crate::account::SignIn>,
    /// Why the history of the vault cannot be trusted, until it verifies.
    warning: Mutex<Option<String>>,
    /// The local playback server, stopped on lock.
    pub(crate) player: Mutex<Option<crate::player::Player>>,
    /// Use the keyring when this computer has joined.
    use_keyring: AtomicBool,
    /// What the last look at the keyring found, and when.
    keyring: Mutex<(Option<Instant>, Option<crate::keyring::State>)>,
    /// The vault is being set aside: no request changes anything now.
    pub(crate) leaving: AtomicBool,
}

/// A pairing request of this device. Its keys live only in memory until
/// the grant is verified; a restart means pairing again.
struct PendingPairing {
    keys: drive_client::pairing::PairingKeys,
    request: Id,
    vault: Id,
    anchor: [u8; 32],
    settings: Settings,
    passphrase: SecretString,
    label: String,
    /// The fingerprint that the owner types on another device.
    code: String,
}

impl Daemon {
    pub fn open(paths: Paths) -> Result<Arc<Self>, String> {
        paths.prepare()?;
        crate::kept::finish(&paths)?;
        crate::account::upgrade(&paths)?;
        let mut journal = Journal::open(&paths.journal())?;
        // Every moving job reconciles after a restart; paused, locked and
        // blocked jobs keep their state.
        journal.after_restart()?;
        let segment_bytes = std::env::var("DRIVE_SEGMENT_BYTES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(drive_archive::crypto::MAX_SEGMENT_PLAINTEXT);
        crate::media::clean_scratch(&paths.state);
        let limits = match fs::read(paths.limits()) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("limits: {e}"))?,
            Err(_) => Limits::default(),
        };
        Ok(Arc::new(Self {
            worker: std::sync::atomic::AtomicBool::new(false),
            catching_up: AtomicBool::new(false),
            working: AtomicBool::new(false),
            own_work: Mutex::new(Instant::now()),
            sources: Mutex::default(),
            search: Mutex::new(None),
            views: Mutex::default(),
            player: Mutex::new(None),
            warning: Mutex::new(None),
            sign_in: Mutex::default(),
            paths,
            journal: Mutex::new(journal),
            keys: Mutex::new(None),
            session: Mutex::new(None),
            wake: (Mutex::new(false), Condvar::new()),
            segment_bytes,
            line: Line::new(limits),
            running: Mutex::default(),
            retry: Mutex::default(),
            down: AtomicBool::new(false),
            token: Arc::default(),
            faults: Faults::from_env(),
            pairing: Mutex::new(None),
            use_keyring: AtomicBool::new(false),
            keyring: Mutex::default(),
            leaving: AtomicBool::new(false),
        }))
    }

    pub fn wake(&self) {
        let (lock, cvar) = &self.wake;
        *lock.lock().expect("wake") = true;
        cvar.notify_all();
    }

    fn settings(&self) -> Result<Settings, String> {
        let text = fs::read(self.paths.settings())
            .map_err(|_| "this device holds no vault; create or pair one".to_string())?;
        serde_json::from_slice(&text).map_err(|e| format!("settings: {e}"))
    }

    /// The vault of this computer, open or locked.
    pub(crate) fn vault_id(&self) -> Option<String> {
        self.settings().ok().map(|s| s.vault)
    }

    fn backoff() -> Backoff {
        match std::env::var("DRIVE_BACKOFF_MS")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            Some(ms) => Backoff {
                base: Duration::from_millis(ms),
                cap: Duration::from_millis(ms * 8),
                attempts: 3,
            },
            None => Backoff::default(),
        }
    }

    fn read_token(settings: &Settings) -> Result<String, String> {
        fs::read_to_string(&settings.token_file)
            .map(|t| t.trim().to_string())
            .map_err(|e| format!("the account session {}: {e}", settings.token_file.display()))
    }

    fn remote(settings: &Settings, device: Option<(Id, [u8; 32])>) -> Result<RemoteStore, String> {
        let mut r = RemoteStore::new(&settings.service, &Self::read_token(settings)?);
        r.backoff = Self::backoff();
        Ok(match device {
            Some((id, seed)) => r.with_device(id, &seed),
            None => r,
        })
    }

    /// The service as this device, for interactive work.
    pub(crate) fn device_remote(&self) -> Result<RemoteStore, String> {
        self.metered_remote(Arc::new(Interactive(self.line.clone())))
    }

    /// Reads a renewed account session for every open store.
    pub(crate) fn use_token(&self) {
        let file = self.settings().map(|s| s.token_file);
        if let Some(t) = file.ok().and_then(|f| fs::read_to_string(f).ok()) {
            *self.token.lock().expect("token") = t.trim().to_string();
        }
    }

    pub(crate) fn line(&self) -> Arc<Line> {
        self.line.clone()
    }

    pub(crate) fn is_locked(&self) -> bool {
        self.keys.lock().expect("keys").is_none()
    }

    pub(crate) fn metered_remote(
        &self,
        meter: Arc<dyn drive_remote::http::Meter>,
    ) -> Result<RemoteStore, String> {
        let settings = self.settings()?;
        let keys = self.keys.lock().expect("keys");
        let k = keys.as_ref().ok_or("the device is locked")?;
        let seed: [u8; 32] = hex::decode(&k.contents.device.device_seed)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or("the device seed")?;
        let token = Self::read_token(&settings)?;
        let mut r = RemoteStore::metered(&settings.service, &token, meter)
            .share_token(self.token.clone())
            .with_device(k.contents.device.device(), &seed);
        r.backoff = Self::backoff();
        Ok(r)
    }

    /// Opens the session from the unlocked state, when the service answers.
    /// A history that was rolled back or replaced is kept as a warning: it
    /// is never a network problem.
    fn open_session(&self) -> Result<(), String> {
        let r = self.try_session();
        self.judge(r.as_ref().map(|_| ()).map_err(|e| e.message.as_str()));
        if matches!(&r, Err(e) if e.kind == ErrorKind::Removed) {
            self.erase()?;
        }
        r.map_err(|e| e.message)
    }

    /// An owner device removed this one, as the verified history says: its
    /// keys, its keyring entry and its caches go. Files that it downloaded
    /// stay; they belong to the person.
    fn erase(&self) -> Result<(), String> {
        write_private(&self.paths.removed(), b"")?;
        let jobs = self.journal.lock().expect("journal").jobs()?;
        for job in jobs
            .iter()
            .filter(|j| !TERMINAL.contains(&j.state.as_str()))
        {
            self.stop_job(job.id);
            if job.direction == "download" {
                self.drop_partial(job, false);
            }
        }
        self.lock()?;
        let _ = crate::keyring::forget(&self.paths.keyring());
        for file in [
            self.paths.keystore(),
            self.paths.settings(),
            self.paths.held(),
        ] {
            match fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: {e}", file.display()))
                }
                _ => {}
            }
        }
        self.journal.lock().expect("journal").clear()?;
        *self.warning.lock().expect("warning") = None;
        Ok(())
    }

    /// Keeps or clears the warning after a read of the history.
    fn judge(&self, read: Result<(), &str>) {
        let mut warning = self.warning.lock().expect("warning");
        match read {
            Ok(()) => *warning = None,
            Err(e)
                if e.contains("security warning") || e.contains("history of this vault forks") =>
            {
                *warning = Some(e.to_string());
            }
            Err(_) => {}
        }
    }

    fn try_session(&self) -> Result<(), ArchiveError> {
        self.settings().map_err(ArchiveError::invalid)?;
        let state = {
            let keys = self.keys.lock().expect("keys");
            keys.as_ref()
                .ok_or_else(|| ArchiveError::invalid("the device is locked"))?
                .contents
                .device
                .clone()
        };
        let vault = state.vault();
        let store = VaultStore {
            remote: self.device_remote().map_err(ArchiveError::invalid)?,
            vault,
        };
        let mut session = Session::open(Arc::new(store), state, drive_client::system_clock)?;
        session.segment_bytes = self.segment_bytes;
        *self.session.lock().expect("session") = Some(session);
        self.save_state().map_err(ArchiveError::invalid)
    }

    /// Saves the last verified head of the session into the keystore.
    fn save_state(&self) -> Result<(), String> {
        let session = self.session.lock().expect("session");
        let mut keys = self.keys.lock().expect("keys");
        if let (Some(s), Some(k)) = (session.as_ref(), keys.as_mut()) {
            k.contents.device = s.state.clone();
            k.save(&self.paths.keystore())?;
        }
        Ok(())
    }

    // -- Commands ------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn create_vault(
        &self,
        service: &str,
        token_file: &Path,
        label: &str,
        passphrase: SecretString,
        kit_out: &Path,
        keyring: bool,
        name: Option<&str>,
    ) -> Result<Value, String> {
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        if let Some(n) = name {
            drive_archive::names::check(n.as_bytes())
                .map_err(|p| format!("the vault cannot be named {n}: {}", p.text()))?;
        }
        if self.paths.keystore().exists() {
            return Err("this device already holds a vault".into());
        }
        if kit_out.exists() {
            return Err(format!(
                "{} exists; the kit is never written over a file",
                kit_out.display()
            ));
        }
        let settings = Settings {
            service: service.into(),
            token_file: token_file.into(),
            vault: String::new(),
        };
        let remote = Self::remote(&settings, None)?;
        let created = drive_client::create_vault(&remote, label, drive_client::system_clock)
            .map_err(|e| e.message)?;
        write_kit(kit_out, &created.kit, None)?;
        let vault = created.state.vault_id.clone();
        let unlocked = Unlocked::create(&self.paths.keystore(), created.state, passphrase)?;
        let _ = fs::remove_file(self.paths.removed());
        write_private(
            &self.paths.settings(),
            &serde_json::to_vec(&Settings {
                vault: vault.clone(),
                ..settings
            })
            .expect("settings"),
        )?;
        *self.keys.lock().expect("keys") = Some(unlocked);
        let keyring = keyring.then(|| self.set_keyring(true).err());
        self.open_session()?;
        // The vault exists now; a name that did not reach it is given later.
        let unnamed = name.and_then(|n| self.view("nameVault", &json!({ "name": n })).err());
        Ok(
            json!({ "vault": vault, "kit": kit_out.display().to_string(), "keyringProblem": keyring.flatten(),
                   "nameProblem": unnamed,
                   "recovery": "created: export done; reopen the kit and verify it before you rely on it" }),
        )
    }

    pub fn unlock(&self, passphrase: SecretString) -> Result<Value, String> {
        let unlocked = Unlocked::open(&self.paths.keystore(), passphrase)?;
        let _ = fs::remove_file(self.paths.held());
        *self.keys.lock().expect("keys") = Some(unlocked);
        {
            let mut j = self.journal.lock().expect("journal");
            for job in j.jobs()? {
                if job.state == "locked" {
                    j.set_state(job.id, "reconciling", "")?;
                }
            }
        }
        // Downloads that were canceled while the names were locked.
        let left = self
            .journal
            .lock()
            .expect("journal")
            .canceled_with_ranges()?;
        for job in left {
            self.drop_partial(&job, true);
        }
        let network = self.open_session().err();
        self.wake();
        Ok(json!({ "unlocked": true, "online": network.is_none(), "note": network }))
    }

    /// Lock evicts the keys and the decrypted catalog; work that needs
    /// them waits in the locked state.
    pub fn lock(&self) -> Result<Value, String> {
        write_private(&self.paths.held(), b"")?;
        self.stop_playing();
        *self.search.lock().expect("search") = None;
        *self.views.lock().expect("views") = Default::default();
        *self.session.lock().expect("session") = None;
        *self.keys.lock().expect("keys") = None;
        let mut j = self.journal.lock().expect("journal");
        for job in j.jobs()? {
            if crate::journal::RESUMABLE.contains(&job.state.as_str()) || job.state == "queued" {
                j.set_state(job.id, "locked", "the device is locked")?;
                self.stop_job(job.id);
            }
        }
        Ok(json!({ "locked": true }))
    }

    /// Unlocks with the keyring, which may ask the person to open it.
    pub fn unlock_with_keyring(&self) -> Result<Value, String> {
        self.unlock(crate::keyring::passphrase(&self.paths.keyring(), true)?)
    }

    /// Lets the keyring of the session unlock this computer, or stops that.
    /// The passphrase always works.
    pub fn set_keyring(&self, on: bool) -> Result<Value, String> {
        if on {
            let passphrase = {
                let keys = self.keys.lock().expect("keys");
                keys.as_ref()
                    .ok_or("the device is locked")?
                    .passphrase()
                    .clone()
            };
            crate::keyring::keep(&self.paths.keyring(), &passphrase)?;
            // The way back is proven before anybody relies on it.
            if let Err(e) = crate::keyring::passphrase(&self.paths.keyring(), false) {
                let _ = crate::keyring::forget(&self.paths.keyring());
                return Err(e);
            }
        } else {
            crate::keyring::forget(&self.paths.keyring())?;
        }
        Ok(json!({ "keyring": on }))
    }

    /// Unlocks at the start of a session as soon as its keyring is open. It
    /// never causes a prompt, and never undoes the lock command.
    pub fn follow_keyring(&self) {
        loop {
            if self.keys.lock().expect("keys").is_some() || self.paths.held().exists() {
                return;
            }
            if self.paths.keyring().exists() {
                if let Ok(p) = crate::keyring::passphrase(&self.paths.keyring(), false) {
                    if self.paths.held().exists() {
                        return;
                    }
                    if let Err(e) = self.unlock(p) {
                        eprintln!("the keyring did not unlock the drive: {e}");
                    }
                    return;
                }
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    }

    /// The keyring as last seen; a look that is old starts another.
    fn keyring_status(self: &Arc<Self>) -> Value {
        let mut k = self.keyring.lock().expect("keyring");
        if k.0.is_none_or(|at| at.elapsed() > Duration::from_secs(15)) {
            k.0 = Some(Instant::now());
            let d = self.clone();
            std::thread::spawn(move || {
                let seen = crate::keyring::state();
                d.keyring.lock().expect("keyring").1 = Some(seen);
            });
        }
        json!({ "on": self.paths.keyring().exists(), "state": k.1.map(|s| s.word()) })
    }

    /// The coverage of each storage target, as the service states it.
    pub fn coverage(&self) -> Result<Value, String> {
        self.owner_session(|s, remote| {
            let c = remote.coverage(s.state.vault()).map_err(|e| e.message)?;
            serde_json::to_value(c).map_err(|e| e.to_string())
        })
    }

    /// Queues an upload. It records what the destination holds now, and
    /// blocks if that changed before it publishes. Without a choice, a file
    /// of this name gets a new version. With `collision`, `ask` accepts only
    /// a free name, `newVersion` also follows a file whose name only looks
    /// alike, and `keepBoth` takes a numbered name when this one is taken:
    /// `name (2).ext`. `alike` are the names of the same source folder that
    /// come beside this one and fold like it.
    pub fn upload(
        &self,
        source: &Path,
        dest: &str,
        collision: Option<&str>,
        alike: Vec<String>,
    ) -> Result<Value, String> {
        let journal_key = self.journal_key("uploads")?;
        let source = fs::canonicalize(source).map_err(|e| format!("{}: {e}", source.display()))?;
        let meta = fs::metadata(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a regular file", source.display()));
        }
        let mut name = source
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("the file name is not UTF-8")?
            .to_string();
        drive_archive::names::check(name.as_bytes()).map_err(|p| {
            format!(
                "preflight: {name} cannot be uploaded: {}; rename it",
                p.text()
            )
        })?;
        let expects = {
            let session = self.session.lock().expect("session");
            match (collision, session.as_ref()) {
                (Some("ask"), _) => Expects::Nothing,
                (None, None) => Expects::Unseen,
                (None, Some(s)) => found_at(s, dest, &name),
                (Some(_), None) => return Err("the service is not reachable; try again".into()),
                (Some("newVersion"), Some(s)) => {
                    let (n, e) = follow(s, dest, &name)?;
                    name = n;
                    e
                }
                (Some("keepBoth"), Some(s)) => {
                    let folder = s.resolve(dest).map_err(|e| e.message)?;
                    let first = name.clone();
                    name = free_name(s, folder, &name, &first);
                    Expects::Beside(first)
                }
                (Some(other), _) => return Err(format!("unknown collision choice {other}")),
            }
        };
        // Only names that the source folder really holds beside this one.
        let alike = view::alike(&json!({ "alike": alike }), &name)
            .into_iter()
            .filter_map(|n| String::from_utf8(n).ok())
            .filter(|n| *n != name && source.with_file_name(n).exists())
            .collect();
        let fingerprint = Fingerprint::of(&source).map_err(|e| e.to_string())?;
        let sealed = Journal::seal_meta(
            &journal_key,
            &Meta {
                source: source.display().to_string(),
                dest: dest.into(),
                name: name.clone(),
                fingerprint,
                revision: 0,
                expects: Some(expects),
                alike,
                mapped: None,
                moved_from: None,
            },
        );
        let id =
            self.journal
                .lock()
                .expect("journal")
                .add_upload(Id::random(), &sealed, meta.len())?;
        self.wake();
        Ok(json!({ "job": id, "name": name }))
    }

    /// The key of the job metadata, to queue or change `what`.
    fn journal_key(&self, what: &str) -> Result<Identity, String> {
        let keys = self.keys.lock().expect("keys");
        keys.as_ref()
            .ok_or_else(|| format!("the device is locked; unlock it to queue {what}"))?
            .journal_key()
    }

    /// Queues the download of a file, or of everything in a folder, into a
    /// local folder. Each version is pinned and its manifest authenticated
    /// now, before anything is scheduled.
    pub fn download(&self, vault_path: &str, dest: &Path) -> Result<Value, String> {
        let journal_key = self.journal_key("downloads")?;
        let dest = fs::canonicalize(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        if !dest.is_dir() {
            return Err(format!("{} is not a folder", dest.display()));
        }
        let (node, plan) = {
            let session = self.session.lock().expect("session");
            let s = session
                .as_ref()
                .ok_or("the service is not reachable; try again")?;
            let id = s.resolve(vault_path).map_err(|e| e.message)?;
            let node = s.catalog.nodes[&id].clone();
            let plan = match node.kind {
                NodeKind::Folder => Some(plan_folder(&s.catalog, &node, &dest)?),
                NodeKind::File => None,
            };
            (node, plan)
        };
        let Some(plan) = plan else {
            let version = node.current_version().ok_or("the file has no version")?;
            if let Some(p) = node.name_problem() {
                return Err(format!("{vault_path}: {}", p.text()));
            }
            let (name, mapped) = written_name(&dest, &node.name_text())?;
            let renamed = usize::from(mapped.is_some());
            let job =
                self.queue_version(&journal_key, vault_path, &name, mapped, version, &dest)?;
            self.wake();
            return Ok(json!({ "job": job, "name": name, "renamed": renamed }));
        };
        for d in &plan.folders {
            fs::create_dir(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        let top = &plan.folders[0];
        if !plan.mapped.is_empty() {
            drive_recover::restore::write_name_map(
                top,
                &plan.mapped,
                &plan.mapped.iter().map(|m| m.written_path.clone()).collect(),
            )
            .map_err(|e| format!("the name map: {e}"))?;
        }
        let mut jobs = Vec::new();
        for f in &plan.files {
            jobs.push(self.queue_version(
                &journal_key,
                &f.path,
                &f.name,
                None,
                &f.version,
                &f.folder,
            )?);
        }
        self.wake();
        Ok(json!({ "folder": top, "jobs": jobs, "renamed": plan.mapped.len() }))
    }

    fn queue_version(
        &self,
        journal_key: &Identity,
        vault_path: &str,
        name: &str,
        mapped: Option<String>,
        version: &VersionEntry,
        dest: &Path,
    ) -> Result<i64, String> {
        let secret = {
            let session = self.session.lock().expect("session");
            let s = session
                .as_ref()
                .ok_or("the service is not reachable; try again")?;
            version_secret(s, &version.manifest_digest, version.revision)?.0
        };
        let plain: Vec<(u64, drive_archive::Digest)> = secret
            .segments
            .iter()
            .map(|g| (g.plaintext_length, g.plaintext_digest))
            .collect();
        let sealed = Journal::seal_meta(
            journal_key,
            &Meta {
                source: vault_path.into(),
                dest: dest.display().to_string(),
                name: name.into(),
                fingerprint: Fingerprint::default(),
                revision: version.revision,
                expects: None,
                alike: Vec::new(),
                mapped,
                moved_from: None,
            },
        );
        self.journal.lock().expect("journal").add_download(
            Id::random(),
            &sealed,
            secret.size,
            version.version_id,
            &version.manifest_digest,
            &plain,
        )
    }

    // -- Pairing ---------------------------------------------------------------

    /// On a new device: makes its keys, asks the service to relay a pairing
    /// request and returns the fingerprint to show.
    pub fn pair(
        &self,
        service: &str,
        token_file: &Path,
        label: &str,
        passphrase: SecretString,
        capabilities: u64,
        keyring: bool,
    ) -> Result<Value, String> {
        use drive_client::pairing::{fingerprint, PairingKeys};
        if self.paths.keystore().exists() {
            return Err("this device already holds a vault".into());
        }
        let settings = Settings {
            service: service.into(),
            token_file: token_file.into(),
            vault: String::new(),
        };
        let keys = PairingKeys::generate();
        let remote = Self::remote(&settings, Some((keys.device_id, *keys.signing.seed())))?;
        let created = remote
            .create_pairing(&drive_protocol::CreatePairing {
                vault_id: None,
                device_id: keys.device_id.hex(),
                signing_key: hex::encode(keys.signing.public()),
                unwrap_recipient: keys.unwrap_recipient(),
                platform: std::env::consts::OS.into(),
                capabilities,
            })
            .map_err(|e| e.message)?;
        let (bootstrap, _) = drive_archive::model::Bootstrap::open(&created.bootstrap)
            .map_err(|e| format!("the bootstrap from the service: {}", e.message))?;
        let request = Id::parse_hex(&created.request_id).map_err(|e| e.message)?;
        let vault = Id::parse_hex(&created.vault_id).map_err(|e| e.message)?;
        let code = fingerprint(
            &bootstrap.trust_anchor,
            request,
            keys.device_id,
            &keys.signing.public(),
            &keys.unwrap_recipient(),
        );
        *self.pairing.lock().expect("pairing") = Some(PendingPairing {
            keys,
            request,
            vault,
            anchor: bootstrap.trust_anchor,
            settings,
            passphrase,
            label: label.into(),
            code: code.clone(),
        });
        self.use_keyring.store(keyring, Ordering::Relaxed);
        Ok(json!({
            "request": request.hex(),
            "fingerprint": code,
            "expiresAt": created.expires_at,
            "note": "type this code on an owner device; this device trusts the vault key it received on first contact and pins it",
        }))
    }

    /// On a new device: checks the outcome; after an approval it verifies
    /// the grant against the pinned trust anchor and keeps the keys.
    pub fn pair_status(&self) -> Result<Value, String> {
        let mut pending = self.pairing.lock().expect("pairing");
        let p = pending
            .as_ref()
            .ok_or("no pairing is in progress; start one with pair")?;
        let remote = Self::remote(
            &p.settings,
            Some((p.keys.device_id, *p.keys.signing.seed())),
        )?;
        let info = remote.get_pairing(p.request).map_err(|e| e.message)?;
        match info.state.as_str() {
            "pending" => return Ok(json!({ "state": "pending" })),
            "approved" => {}
            other => {
                *pending = None;
                return Ok(json!({ "state": other }));
            }
        }
        let envelope = drive_protocol::b64::decode(info.envelope.as_deref().ok_or("no envelope")?)?;
        let grant =
            Id::parse_hex(info.grant_id.as_deref().ok_or("no grant")?).map_err(|e| e.message)?;
        let store = Arc::new(VaultStore {
            remote: Self::remote(
                &p.settings,
                Some((p.keys.device_id, *p.keys.signing.seed())),
            )?,
            vault: p.vault,
        });
        let state = drive_client::pairing::complete_pairing(
            store,
            &p.keys,
            p.anchor,
            p.vault,
            grant,
            &envelope,
            &p.label,
            drive_client::system_clock,
        )
        .map_err(|e| e.message)?;
        let unlocked = Unlocked::create(&self.paths.keystore(), state, p.passphrase.clone())?;
        let _ = fs::remove_file(self.paths.removed());
        write_private(
            &self.paths.settings(),
            &serde_json::to_vec(&Settings {
                vault: p.vault.hex(),
                ..p.settings.clone()
            })
            .expect("settings"),
        )?;
        *pending = None;
        drop(pending);
        *self.keys.lock().expect("keys") = Some(unlocked);
        let problem = self
            .use_keyring
            .swap(false, Ordering::Relaxed)
            .then(|| self.set_keyring(true).err());
        self.open_session()?;
        self.wake();
        Ok(json!({ "state": "paired", "keyringProblem": problem.flatten() }))
    }

    pub(crate) fn owner_session<T>(
        &self,
        f: impl FnOnce(&mut Session, &RemoteStore) -> Result<T, String>,
    ) -> Result<T, String> {
        let remote = self.device_remote()?;
        let mut session = self.session.lock().expect("session");
        let s = session
            .as_mut()
            .ok_or("the service is not reachable; try again")?;
        let read = s.reload();
        self.judge(read.as_ref().map(|_| ()).map_err(|e| e.message.as_str()));
        if let Err(e) = read {
            drop(session);
            if e.kind == ErrorKind::Removed {
                self.erase()?;
            }
            return Err(e.message);
        }
        let r = f(s, &remote)?;
        drop(session);
        self.save_state()?;
        Ok(r)
    }

    pub(crate) fn sign_in_state(&self) -> std::sync::MutexGuard<'_, crate::account::SignIn> {
        self.sign_in.lock().expect("sign-in")
    }

    /// Opens the vault again on the next step, with the current token.
    pub(crate) fn drop_session(&self) {
        *self.session.lock().expect("session") = None;
        self.wake();
    }

    /// The session, for readers that hold it only briefly.
    pub(crate) fn session_ref(&self) -> &Mutex<Option<Session>> {
        &self.session
    }

    /// Runs `f` on the unlocked keystore and saves it after.
    pub(crate) fn with_keys<T>(
        &self,
        f: impl FnOnce(&mut Unlocked) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut keys = self.keys.lock().expect("keys");
        let k = keys.as_mut().ok_or("the device is locked")?;
        let r = f(k)?;
        k.save(&self.paths.keystore())?;
        Ok(r)
    }

    pub fn pairings(&self) -> Result<Value, String> {
        self.owner_session(|s, remote| {
            let list = remote.list_pairings(s.state.vault()).map_err(|e| e.message)?;
            Ok(json!({ "pairings": list.iter().map(|p| json!({
                "request": p.request_id, "device": p.device_id, "platform": p.platform,
                "capabilities": drive_archive::model::caps::names(p.capabilities), "expiresAt": p.expires_at,
            })).collect::<Vec<_>>() }))
        })
    }

    /// On an owner device: approves only when the typed code matches.
    pub fn approve(
        &self,
        request: &str,
        code: &str,
        label: &str,
        capabilities: u64,
    ) -> Result<Value, String> {
        let request = Id::parse_hex(request).map_err(|e| e.message)?;
        self.owner_session(|s, remote| {
            let caps = (capabilities != 0).then_some(capabilities);
            let device = remote
                .get_pairing(request)
                .map_err(|e| e.message)?
                .device_id;
            let grant = drive_remote::approve_pairing(s, remote, request, code, label, caps)
                .map_err(|e| e.message)?;
            Ok(json!({ "state": "approved", "device": device, "grant": grant.hex() }))
        })
    }

    pub fn reject(&self, request: &str) -> Result<Value, String> {
        let request = Id::parse_hex(request).map_err(|e| e.message)?;
        let remote = self.device_remote()?;
        let state = remote
            .decide_pairing(
                request,
                &drive_protocol::DecidePairing {
                    decision: "reject".into(),
                    grant_id: None,
                    access_epoch: None,
                    envelope: None,
                },
            )
            .map_err(|e| e.message)?;
        Ok(json!({ "state": state }))
    }

    pub fn devices(&self) -> Result<Value, String> {
        self.owner_session(|s, remote| {
            let list = remote.devices(s.state.vault()).map_err(|e| e.message)?;
            Ok(json!({ "devices": list.iter().map(|d| {
                let label = drive_archive::crypto::open(&d.label, &s.keys.catalogs(), 4096)
                    .ok()
                    .map(|l| String::from_utf8_lossy(&l).into_owned());
                json!({ "device": d.device_id, "label": label, "state": d.state,
                        "capabilities": drive_archive::model::caps::names(d.capabilities),
                        "lastSeen": d.last_seen, "thisDevice": d.device_id == s.state.device_id })
            }).collect::<Vec<_>>() }))
        })
    }

    /// A change of the tree: mkdir, rename, move, trash or untrash. It is
    /// one signed revision, published before the call returns.
    /// `untrash` may name the folder to restore into, and keep both items
    /// when the name is taken.
    pub fn tree(
        &self,
        op: &str,
        path: &str,
        arg: Option<&str>,
        keep_both: bool,
    ) -> Result<Value, String> {
        self.owner_session(|s, _| {
            let second = || arg.ok_or_else(|| format!("{op} needs a second argument"));
            let folder = |s: &Session, path: &str| -> Result<Id, String> {
                let id = s.resolve(path).map_err(|e| e.message)?;
                view::live_folder(s, id).map_err(|e| format!("{path}: {}", e.message))?;
                Ok(id)
            };
            // Nothing is signed that a reader would skip.
            if matches!(op, "rename" | "move" | "trash") {
                let id = s.resolve(path).map_err(|e| e.message)?;
                view::below_root(s, id).map_err(|e| e.message)?;
            }
            match op {
                "mkdir" => {
                    let (parent, _) = drive_client::split_path(path).map_err(|e| e.message)?;
                    folder(s, parent)?;
                    s.mkdir(path).map_err(|e| e.message)?;
                }
                "rename" => s.rename(path, second()?).map_err(|e| e.message)?,
                "move" => {
                    folder(s, second()?)?;
                    s.move_to(path, second()?).map_err(|e| e.message)?
                }
                "trash" => s.trash(path).map_err(|e| e.message)?,
                "untrash" => {
                    let mut req = json!({
                        "id": s.resolve_trashed(path).map_err(|e| e.message)?.hex(),
                        "keepBoth": keep_both,
                    });
                    if let Some(to) = arg {
                        req["folder"] = json!(folder(s, to)?.hex());
                    }
                    self.views
                        .lock()
                        .expect("views")
                        .answer(s, "untrashItem", &req)
                        .map_err(|e| e.message)?;
                }
                other => return Err(format!("unknown tree operation {other}")),
            }
            Ok(json!({ "revision": s.head().0 }))
        })
    }

    /// One view of the vault or one change of its tree, as every client
    /// shows it. A read answers from the verified catalog at once; a change
    /// reads the head first and saves the device state after. A script may
    /// name the item by `path` instead of `id`.
    pub fn view(&self, op: &str, req: &Value) -> Result<Value, String> {
        const READS: &[&str] = &[
            "vault",
            "folder",
            "facts",
            "folders",
            "versions",
            "trashList",
            "search",
            "preflight",
        ];
        const CHANGES: &[&str] = &[
            "newFolder",
            "nameVault",
            "renameItem",
            "moveItem",
            "trashItem",
            "untrashItem",
            "purgeItem",
            "restoreItemVersion",
        ];
        let answer = |s: &mut Session| {
            let mut req = req.clone();
            if let (Some(path), true) = (req["path"].as_str(), req["id"].is_null()) {
                let id = s
                    .resolve(path)
                    .or_else(|_| s.resolve_trashed(path))
                    .map_err(|e| e.message)?;
                req["id"] = json!(id.hex());
            }
            self.views
                .lock()
                .expect("views")
                .answer(s, op, &req)
                .map_err(|e| e.message)?
                .ok_or_else(|| format!("unknown view {op}"))
        };
        if CHANGES.contains(&op) {
            return self.owner_session(|s, remote| {
                let mut v = answer(s)?;
                if op == "purgeItem" {
                    let gone: Vec<Id> = v["purged"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| Id::parse_hex(v.as_str()?).ok())
                        .collect();
                    v["derivativesDropped"] =
                        json!(crate::maintenance::drop_now(remote, s.state.vault(), &gone));
                }
                Ok(v)
            });
        }
        if !READS.contains(&op) {
            return Err(format!("unknown view {op}"));
        }
        if self.keys.lock().expect("keys").is_none() {
            return Err("the device is locked".into());
        }
        let mut session = self.session.lock().expect("session");
        answer(
            session
                .as_mut()
                .ok_or("the service is not reachable; try again")?,
        )
    }

    /// Proves a saved kit: it must open this vault and restore a probe from
    /// storage by itself. Only then is recovery ready.
    pub fn test_kit(&self, path: &Path, passphrase: Option<SecretString>) -> Result<Value, String> {
        let (kit, _) = read_kit(path, passphrase)?;
        self.owner_session(|s, _| {
            s.check_kit(&kit).map_err(|e| e.message)?;
            s.ensure_probe().map_err(|e| e.message)?;
            drive_client::recovery::round_trip(
                kit,
                vec![s.store.source().map_err(|e| e.message)?],
                &Session::probe_path(),
                &s.probe_bytes(),
            )
            .map_err(|e| e.message)?;
            s.state.status = drive_client::state::RecoveryStatus::RecoveryReady;
            Ok(json!({ "recovery": "recovery-ready" }))
        })
    }

    /// Writes a new kit file with the key of a saved one and the present
    /// storage locations. The old file stays and keeps working.
    pub fn refresh_kit(
        &self,
        path: &Path,
        out: &Path,
        passphrase: Option<SecretString>,
    ) -> Result<Value, String> {
        let (kit, protected) = read_kit(path, passphrase.clone())?;
        self.owner_session(|s, remote| {
            let c = remote.coverage(s.state.vault()).map_err(|e| e.message)?;
            let at: Vec<String> = c.targets.iter().map(|t| t.location.clone()).collect();
            let kit = s.refresh_kit(kit, at.clone()).map_err(|e| e.message)?;
            write_kit(out, &kit, passphrase.filter(|_| protected))?;
            Ok(json!({ "kit": out.display().to_string(), "locations": at }))
        })
    }

    /// Reads the history again, for changes of other devices.
    pub fn refresh(&self) -> Result<Value, String> {
        self.owner_session(|s, _| Ok(json!({ "head": s.head().0 })))
    }

    /// A local search over names and paths at the verified head. The query
    /// never leaves this device.
    pub fn search(&self, query: &str, include_trash: bool) -> Result<Value, String> {
        let index = self.owner_session(|s, _| {
            let mut cached = self.search.lock().expect("search");
            if cached
                .as_ref()
                .is_none_or(|i| i.coverage().revision != s.catalog.revision)
            {
                *cached = Some(drive_client::search::SearchIndex::build(&s.catalog));
            }
            Ok(cached.clone().expect("built"))
        })?;
        let hits = index.query(query, include_trash, 200);
        let c = index.coverage();
        Ok(json!({
            "query": query,
            "results": hits.iter().map(|h| json!({
                "path": h.path, "kind": if h.folder { "folder" } else { "file" }, "trashed": h.trashed,
            })).collect::<Vec<_>>(),
            "coverage": { "indexed": c.indexed, "total": c.total, "revision": c.revision,
                          "complete": c.complete() },
        }))
    }

    /// The children of a folder at the verified head, from the catalog.
    pub fn ls(&self, path: &str) -> Result<Value, String> {
        self.owner_session(|s, _| {
            let id = s.resolve(path).map_err(|e| e.message)?;
            let c = &s.catalog;
            let entries: Vec<Value> = c
                .children(id)
                .into_iter()
                .filter(|n| n.trashed.is_none() && !n.purged && !n.is_system())
                .map(|n| {
                    let cur = n.current_version();
                    json!({
                        "name": n.name_text(),
                        "kind": if n.kind == NodeKind::Folder { "folder" } else { "file" },
                        "versions": n.versions.iter().filter(|v| !v.purged).count(),
                        "currentRevision": cur.map(|v| v.revision),
                    })
                })
                .collect();
            Ok(json!({ "path": path, "revision": s.head().0, "entries": entries }))
        })
    }

    /// On an owner device: writes a snapshot of the head and a head
    /// checkpoint to every recovery root.
    pub fn snapshot(&self) -> Result<Value, String> {
        self.owner_session(|s, remote| {
            let vault = s.state.vault();
            let snap = s.snapshot().map_err(|e| e.message)?;
            let stored = remote.put_record(vault, &snap).map_err(|e| e.message)?;
            let cp = remote
                .put_record(vault, &s.checkpoint())
                .map_err(|e| e.message)?;
            Ok(
                json!({ "snapshot": stored.digest, "revision": stored.number,
                       "checkpoint": cp.digest }),
            )
        })
    }

    pub fn revoke(&self, device: &str) -> Result<Value, String> {
        let device = Id::parse_hex(device).map_err(|e| e.message)?;
        self.owner_session(|s, _| {
            let n = s.revoke_device(device).map_err(|e| e.message)?;
            Ok(json!({ "revoked": n }))
        })
    }

    pub fn jobs(&self) -> Result<Value, String> {
        let key = self
            .keys
            .lock()
            .expect("keys")
            .as_ref()
            .and_then(|k| k.journal_key().ok());
        let speeds: HashMap<i64, u64> = self
            .running
            .lock()
            .expect("running")
            .iter()
            .map(|(id, m)| (*id, m.speed()))
            .collect();
        let j = self.journal.lock().expect("journal");
        let mut out = Vec::new();
        for job in j.jobs()? {
            let meta = key
                .as_ref()
                .and_then(|k| Journal::open_meta(k, &job.meta).ok());
            out.push(json!({
                "job": job.id,
                "direction": job.direction,
                "state": job.state,
                "reason": job.reason,
                "name": meta.as_ref().map(|m| m.name.clone()),
                "dest": meta.as_ref().map(|m| m.dest.clone()),
                // The file of the vault that the job is about.
                "vaultPath": meta.as_ref().map(|m| match job.direction.as_str() {
                    "download" => vault_path(&m.source),
                    _ => vault_path(&format!("{}/{}", m.dest, m.name)),
                }),
                "size": job.size,
                "confirmedBytes": j.confirmed_bytes(job.id)?,
                "bytesPerSecond": speeds.get(&job.id),
                "priority": job.priority,
                "segmentsSent": job.segments_sent,
                "revision": job.revision,
                // Beside trying again: what `resume` accepts as `resolution`.
                "resolutions": resolutions(&job),
                // The service drops the session of an upload that rests.
                "expiresAt": (job.state == "paused" && job.direction == "upload" && job.session_id.is_some())
                    .then(|| job.active_at as u64 + PAUSED_UPLOAD_GRACE),
                "incident": Some(&job.incident).filter(|i| !i.is_empty()),
            }));
        }
        Ok(json!({ "jobs": out }))
    }

    pub fn job(&self, id: i64) -> Result<Value, String> {
        let all = self.jobs()?;
        all["jobs"]
            .as_array()
            .and_then(|a| a.iter().find(|j| j["job"] == id).cloned())
            .ok_or_else(|| format!("no job {id}"))
    }

    pub fn pause(&self, id: Option<i64>) -> Result<Value, String> {
        let mut j = self.journal.lock().expect("journal");
        let mut n = 0;
        for job in j.jobs()? {
            if id.is_none_or(|i| i == job.id)
                && j.transition(
                    job.id,
                    &[
                        "queued",
                        "preparing",
                        "transferring",
                        "reconciling",
                        "waitingForNetwork",
                        "locked",
                    ],
                    "paused",
                    "paused by the user",
                )?
            {
                self.stop_job(job.id);
                n += 1;
            }
        }
        Ok(json!({ "paused": n }))
    }

    pub fn resume(&self, id: Option<i64>) -> Result<Value, String> {
        let mut j = self.journal.lock().expect("journal");
        let mut n = 0;
        for job in j.jobs()? {
            if id.is_none_or(|i| i == job.id)
                && j.transition(
                    job.id,
                    &["paused", "blocked", "waitingForNetwork"],
                    "reconciling",
                    "",
                )?
            {
                self.retry.lock().expect("retry").remove(&job.id);
                n += 1;
            }
        }
        drop(j);
        self.wake();
        Ok(json!({ "resumed": n }))
    }

    /// Takes one blocked job up again with a choice that fits its reason:
    /// `newVersion` or `keepBoth` for a name that the vault holds, `folder`
    /// for a download that needs another place, `restart` for a source that
    /// changed.
    pub fn resolve(
        &self,
        id: Option<i64>,
        how: &str,
        folder: Option<&Path>,
    ) -> Result<Value, String> {
        let id = id.ok_or("a resolution is for one job")?;
        let job = self
            .journal
            .lock()
            .expect("journal")
            .job(id)?
            .ok_or_else(|| format!("no job {id}"))?;
        if job.state != "blocked" {
            return Err(format!("job {id} is {}, not blocked", job.state));
        }
        if !resolutions(&job).contains(&how) {
            return Err(format!("{how} does not resolve job {id}: {}", job.reason));
        }
        let key = self.journal_key("jobs")?;
        let mut meta = Journal::open_meta(&key, &job.meta)?;
        let moved = match how {
            // The choice is for the destination as the owner sees it now.
            "newVersion" => {
                (meta.name, meta.expects) = self.owner_session(|s, _| {
                    let (name, expects) = follow(s, &meta.dest, &meta.name)?;
                    Ok((name, Some(expects)))
                })?;
                self.resolved(id, &key, &meta)?
            }
            "keepBoth" => {
                let first = match meta.expects.take() {
                    Some(Expects::Beside(first)) => first,
                    _ => meta.name.clone(),
                };
                meta.expects = Some(Expects::Beside(first));
                self.resolved(id, &key, &meta)?
            }
            "folder" => {
                let to = folder.ok_or("choose the folder with folder")?;
                let to = fs::canonicalize(to).map_err(|e| format!("{}: {e}", to.display()))?;
                if !to.is_dir() {
                    return Err(format!("{} is not a folder", to.display()));
                }
                let original = vault_name_of(&meta.source).to_string();
                let before = Self::partial_path(&meta, &job);
                (meta.name, meta.mapped) = written_name(&to, &original)?;
                meta.dest = to.display().to_string();
                let after = Self::partial_path(&meta, &job);
                let first = meta.moved_from.clone().map(PathBuf::from);
                // The ranges are taken over from the first partial file; one
                // that was only begun since is dropped.
                let from = first.clone().unwrap_or_else(|| before.clone());
                meta.moved_from = (from != after).then(|| from.display().to_string());
                let moved = self.resolved(id, &key, &meta)?;
                if moved && first.is_some() && before != after && before != from {
                    let _ = fs::remove_file(&before);
                }
                moved
            }
            _ => {
                if let Some(md) = job.manifest_digest {
                    // An earlier commit may have arrived after all.
                    if self
                        .owner_session(|s, _| Ok(committed_at(s, &md)))?
                        .is_some()
                    {
                        return self.resume(Some(id));
                    }
                }
                let source = Path::new(&meta.source);
                let now = fs::metadata(source).map_err(|e| format!("{}: {e}", meta.source))?;
                if !now.is_file() {
                    return Err(format!("{} is not a regular file", meta.source));
                }
                meta.fingerprint = Fingerprint::of(source).map_err(|e| e.to_string())?;
                let moved = self.journal.lock().expect("journal").start_over(
                    id,
                    Id::random(),
                    &Journal::seal_meta(&key, &meta),
                    meta.fingerprint.size,
                )?;
                if moved {
                    // Nothing of the first attempt is used again.
                    self.forget_version_key(&job)?;
                    if let (Some(session), Ok(remote)) = (job.session_id, self.device_remote()) {
                        let _ = remote.cancel_upload(session, job.operation_id);
                    }
                }
                moved
            }
        };
        if !moved {
            return Err(format!("job {id} is not blocked any more"));
        }
        self.retry.lock().expect("retry").remove(&id);
        self.wake();
        Ok(json!({ "resumed": 1, "job": id, "name": meta.name, "dest": meta.dest }))
    }

    fn resolved(&self, id: i64, key: &Identity, meta: &Meta) -> Result<bool, String> {
        let sealed = Journal::seal_meta(key, meta);
        self.journal.lock().expect("journal").resolve(id, &sealed)
    }

    /// Cancel before the signature fences the session of an upload; before
    /// its file is placed it ends a download and removes what was fetched.
    /// It never changes an existing file.
    pub fn cancel(&self, id: i64) -> Result<Value, String> {
        let job = self
            .journal
            .lock()
            .expect("journal")
            .job(id)?
            .ok_or_else(|| format!("no job {id}"))?;
        if TERMINAL.contains(&job.state.as_str()) {
            return Err(format!("job {id} is {}", job.state));
        }
        let download = job.direction == "download";
        if !download && (job.state == "publishing" || job.manifest_digest.is_some()) {
            return Err(
                "the signature of this version may be sent; it publishes and can then go to trash"
                    .into(),
            );
        }
        let mut from = vec![
            "queued",
            "preparing",
            "transferring",
            "reconciling",
            "waitingForNetwork",
            "paused",
            "blocked",
            "locked",
        ];
        let why = if download {
            from.push("publishing");
            "canceled by the user"
        } else {
            "canceled by the user before the signature"
        };
        let moved = self
            .journal
            .lock()
            .expect("journal")
            .transition(id, &from, "canceled", why)?;
        if !moved {
            return Err(format!("job {id} cannot be canceled now"));
        }
        self.stop_job(id);
        if download {
            // A thread that still runs the job drops the ranges at its end.
            let running = self.running.lock().expect("running").contains_key(&id);
            self.drop_partial(&job, !running);
            return Ok(json!({ "canceled": id }));
        }
        if let (Some(session), Ok(remote)) = (job.session_id, self.device_remote()) {
            let _ = remote.cancel_upload(session, job.operation_id);
        }
        self.forget_version_key(&job)?;
        Ok(json!({ "canceled": id }))
    }

    /// Removes the partial file of a canceled download, and its ranges from
    /// the journal. While the device is locked nobody knows where the file
    /// is: the ranges stay, and the next unlock finds them.
    fn drop_partial(&self, job: &Job, ranges: bool) {
        let Ok(key) = self.journal_key("jobs") else {
            return;
        };
        // The metadata may have changed since the caller read the job.
        let mut j = self.journal.lock().expect("journal");
        let sealed = j.job(job.id).ok().flatten().map(|j| j.meta);
        let Some(meta) = sealed.and_then(|m| Journal::open_meta(&key, &m).ok()) else {
            return;
        };
        let _ = fs::remove_file(Self::partial_path(&meta, job));
        if let Some(old) = &meta.moved_from {
            let _ = fs::remove_file(old);
        }
        if ranges {
            let _ = j.drop_ranges(job.id);
        }
    }

    pub fn status(self: &Arc<Self>) -> Result<Value, String> {
        let settings = self.settings().ok();
        let locked = self.keys.lock().expect("keys").is_none();
        let independent = self.independent_status();
        let session = self.session.lock().expect("session");
        let head = session.as_ref().map(|s| s.head().0);
        let mut counts: HashMap<String, u64> = HashMap::new();
        for job in self.journal.lock().expect("journal").jobs()? {
            *counts.entry(job.state).or_default() += 1;
        }
        Ok(json!({
            "protocol": crate::ipc::IPC_VERSION,
            "vault": settings.as_ref().map(|s| s.vault.clone()),
            "service": settings.map(|s| s.service),
            "locked": locked,
            "online": session.is_some(),
            "head": head,
            "jobs": counts,
            "independent": independent,
            "account": self.account(),
            "kept": crate::kept::list(&self.paths),
            "keyring": self.keyring_status(),
            "limits": self.line.limits(),
            "mostWorkers": MAX_WORKERS,
            // Not while a call asks the service about it.
            "pairingCode": self.pairing.try_lock().ok().and_then(|p| Some(p.as_ref()?.code.clone())),
            "removed": self.paths.removed().exists(),
            "securityWarning": *self.warning.lock().expect("warning"),
            "reviewed": false,
            "notice": "the protocol has not been externally reviewed; keep another copy of irreplaceable files",
        }))
    }

    fn forget_version_key(&self, job: &Job) -> Result<(), String> {
        let mut keys = self.keys.lock().expect("keys");
        if let Some(k) = keys.as_mut() {
            if k.contents
                .version_keys
                .remove(&job.operation_id.hex())
                .is_some()
            {
                k.save(&self.paths.keystore())?;
            }
        }
        Ok(())
    }

    // -- Scheduler -------------------------------------------------------------

    /// Runs jobs until the process ends.
    pub fn run_scheduler(self: &Arc<Self>) {
        loop {
            let busy = self.schedule();
            // A long transfer outlives an account session.
            self.renew_account();
            if !busy {
                self.look_for_work();
                self.access_due();
            }
            let now = Instant::now();
            let wait = self
                .retry
                .lock()
                .expect("retry")
                .values()
                .map(|(_, at)| at.saturating_duration_since(now))
                .filter(|d| !d.is_zero())
                .min()
                .unwrap_or(Duration::MAX)
                .min(Duration::from_secs(2));
            let (lock, cvar) = &self.wake;
            let mut woken = lock.lock().expect("wake");
            if !*woken {
                woken = cvar.wait_timeout(woken, wait).expect("wake").0;
            }
            *woken = false;
        }
    }

    /// Starts the jobs whose turn it is and asks the others to make way.
    /// True while a job runs.
    fn schedule(self: &Arc<Self>) -> bool {
        let busy = || !self.running.lock().expect("running").is_empty();
        if self.keys.lock().expect("keys").is_none() {
            return busy();
        }
        if self.session.lock().expect("session").is_none() {
            if self.open_session().is_err() {
                self.down.store(true, Ordering::SeqCst);
                return busy();
            }
            if self.down.swap(false, Ordering::SeqCst) {
                // The service is back: nobody waits for the rest of a pause.
                self.retry.lock().expect("retry").clear();
            }
        }
        let Ok(list) = self.journal.lock().expect("journal").runnable() else {
            return busy();
        };
        let now = Instant::now();
        let ready: Vec<(i64, i64)> = {
            let retry = self.retry.lock().expect("retry");
            list.iter()
                .filter(|(id, _)| retry.get(id).is_none_or(|(_, at)| *at <= now))
                .copied()
                .collect()
        };
        let mut running = self.running.lock().expect("running");
        if let Some((_, top)) = ready.first().copied() {
            for (id, _) in list.iter().filter(|(_, p)| *p < top) {
                if let Some(m) = running.get(id) {
                    m.yielded.store(true, Ordering::SeqCst);
                    m.stop();
                }
            }
            for (id, _) in ready.iter().filter(|(_, p)| *p == top) {
                if running.len() >= MAX_JOBS {
                    break;
                }
                if running.contains_key(id) {
                    continue;
                }
                let meter = JobMeter::new(self.line.clone());
                running.insert(*id, meter.clone());
                let (me, id) = (self.clone(), *id);
                std::thread::spawn(move || {
                    // Also after a panic the job counts as ended.
                    struct Ended(Arc<Daemon>, i64);
                    impl Drop for Ended {
                        fn drop(&mut self) {
                            self.0.running.lock().expect("running").remove(&self.1);
                            self.0.wake();
                        }
                    }
                    let ended = Ended(me, id);
                    ended.0.run_job(id, &meter);
                });
            }
        }
        !running.is_empty()
    }

    fn run_job(self: &Arc<Self>, id: i64, meter: &Arc<JobMeter>) {
        let job = match self.journal.lock().expect("journal").job(id) {
            Ok(Some(j)) => j,
            _ => return,
        };
        let result = if job.direction == "download" {
            self.run_download(&job, meter)
        } else {
            self.run_upload(&job, meter)
        };
        if job.direction == "download" {
            let now = self.journal.lock().expect("journal").job(id);
            if now.is_ok_and(|j| j.is_some_and(|j| j.state == "canceled")) {
                self.drop_partial(&job, true);
                return;
            }
        }
        let Err(stop) = result else {
            self.retry.lock().expect("retry").remove(&id);
            return;
        };
        let mut j = self.journal.lock().expect("journal");
        if meter.yielded.load(Ordering::SeqCst) {
            let moving = [
                "preparing",
                "transferring",
                "reconciling",
                "waitingForNetwork",
            ];
            let why = "a transfer with a higher priority goes first";
            let _ = j.transition(id, &moving, "queued", why);
            return;
        }
        if meter.stopped() {
            // The user or the lock recorded the new state already.
            return;
        }
        let (to, why) = match stop {
            Stop::Interrupted => return,
            Stop::Network(m) => ("waitingForNetwork", m),
            Stop::Blocked(m) => ("blocked", m),
            Stop::Failed(m) => ("failed", m),
        };
        let _ = j.transition(id, crate::journal::RESUMABLE, to, &why);
        drop(j);
        if to == "waitingForNetwork" {
            let mut retry = self.retry.lock().expect("retry");
            let tries = retry.get(&id).map_or(0, |(n, _)| *n);
            let at = Instant::now() + Self::backoff().delay(tries, None);
            retry.insert(id, (tries + 1, at));
            drop(retry);
            *self.session.lock().expect("session") = None;
        } else {
            self.refused(&why);
        }
    }

    /// The service refused this device. An owner device may have removed
    /// it: the next step reads the signed history, which alone tells.
    pub(crate) fn refused(&self, why: &str) {
        if why.contains("grantDenied") {
            self.drop_session();
        }
    }

    /// Ends the exchanges of a running job, after its state was changed.
    fn stop_job(&self, id: i64) {
        if let Some(m) = self.running.lock().expect("running").get(&id) {
            m.stop();
        }
    }

    /// Changes the limits that `new` names; null removes one.
    pub fn set_limits(&self, new: &Value) -> Result<Value, String> {
        let mut l = self.line.limits();
        for (name, field) in [("upload", &mut l.upload), ("download", &mut l.download)] {
            match &new[name] {
                Value::Null if new.get(name).is_none() => {}
                Value::Null => *field = None,
                v => {
                    let n = v
                        .as_u64()
                        .ok_or("a limit is a whole number of bytes per second")?;
                    if n < SLOWEST {
                        return Err(format!(
                            "the lowest limit is {} KiB per second",
                            SLOWEST >> 10
                        ));
                    }
                    *field = Some(n);
                }
            }
        }
        if let Some(n) = new["workers"].as_u64() {
            if n == 0 || n > MAX_WORKERS as u64 {
                return Err(format!("between 1 and {MAX_WORKERS} segments move at once"));
            }
            l.workers = n as usize;
        }
        write_private(
            &self.paths.limits(),
            &serde_json::to_vec(&l).expect("limits"),
        )?;
        self.line.set_limits(l);
        Ok(json!({ "limits": l }))
    }

    pub fn set_priority(&self, id: i64, priority: i64) -> Result<Value, String> {
        if !(-1..=1).contains(&priority) {
            return Err("a priority is -1, 0 or 1".into());
        }
        let done = self
            .journal
            .lock()
            .expect("journal")
            .set_priority(id, priority)?;
        if !done {
            return Err(format!("job {id} has ended or does not exist"));
        }
        self.wake();
        Ok(json!({ "job": id, "priority": priority }))
    }

    /// The job's state unless the user changed it meanwhile.
    fn still(&self, job: i64, expected: &str) -> Result<(), Stop> {
        let state = self
            .journal
            .lock()
            .expect("journal")
            .job(job)
            .map_err(Stop::Failed)?
            .map(|j| j.state)
            .unwrap_or_default();
        if state == expected {
            Ok(())
        } else {
            Err(Stop::Interrupted)
        }
    }

    fn set(&self, job: i64, from: &[&str], to: &str) -> Result<(), Stop> {
        let moved = self
            .journal
            .lock()
            .expect("journal")
            .transition(job, from, to, "")
            .map_err(Stop::Failed)?;
        if moved {
            Ok(())
        } else {
            Err(Stop::Interrupted)
        }
    }

    fn version_key(&self, job: &Job) -> Result<Identity, Stop> {
        let mut keys = self.keys.lock().expect("keys");
        let k = keys.as_mut().ok_or(Stop::Interrupted)?;
        let op = job.operation_id.hex();
        if let Some(text) = k.contents.version_keys.get(&op) {
            return Identity::parse(text).map_err(|e| Stop::Failed(e.message));
        }
        use age::secrecy::ExposeSecret;
        let key = Identity::generate();
        k.contents
            .version_keys
            .insert(op, key.secret().expose_secret().to_string());
        k.save(&self.paths.keystore()).map_err(Stop::Failed)?;
        Ok(key)
    }

    fn meta(&self, job: &Job) -> Result<Meta, Stop> {
        let key = self
            .keys
            .lock()
            .expect("keys")
            .as_ref()
            .ok_or(Stop::Interrupted)?
            .journal_key()
            .map_err(Stop::Failed)?;
        Journal::open_meta(&key, &job.meta).map_err(Stop::Failed)
    }

    fn keep_meta(&self, job: &Job, meta: &Meta) -> Result<(), Stop> {
        let key = self.journal_key("jobs").map_err(|_| Stop::Interrupted)?;
        self.journal
            .lock()
            .expect("journal")
            .set_meta(job.id, &Journal::seal_meta(&key, meta))
            .map_err(Stop::Failed)
    }

    fn changed(why: &str) -> Stop {
        Stop::Blocked(format!("source changed: {why}; restart as a new version"))
    }

    fn check_source(meta: &Meta) -> Result<(), Stop> {
        match Fingerprint::of(Path::new(&meta.source)) {
            Ok(f) if f == meta.fingerprint => Ok(()),
            Ok(_) => Err(Self::changed("its size, times or identity differ")),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(Stop::Blocked(
                format!("denied permission: {}: {e}", meta.source),
            )),
            Err(e) => Err(Self::changed(&format!("it cannot be read: {e}"))),
        }
    }

    // -- Upload ------------------------------------------------------------------

    fn run_upload(self: &Arc<Self>, job: &Job, meter: &Arc<JobMeter>) -> Result<(), Stop> {
        let mut meta = self.meta(job)?;
        let mut job = job.clone();
        if job.state == "queued" {
            self.set(job.id, &["queued"], "preparing")?;
            job.state = "preparing".into();
        }
        if job.state == "reconciling" && job.manifest_digest.is_some() {
            // A commit may have been sent: its outcome comes first.
            self.set(job.id, &["reconciling"], "publishing")?;
            job.state = "publishing".into();
        }
        if matches!(
            job.state.as_str(),
            "preparing" | "reconciling" | "waitingForNetwork"
        ) {
            Self::check_source(&meta)?;
            let key = self.version_key(&job)?;
            let _ = key;
            let remote = self.device_remote().map_err(Stop::Network)?;
            let (vault, bounds, lens) = {
                let session = self.session.lock().expect("session");
                let s = session.as_ref().ok_or(Stop::Network("no session".into()))?;
                if meta.expects == Some(Expects::Unseen) {
                    meta.expects = Some(found_at(s, &meta.dest, &meta.name));
                    self.keep_meta(&job, &meta)?;
                }
                let lens = plain_lengths(job.size, s.segment_bytes as u64);
                (s.state.vault(), s.segment_bounds(job.size), lens)
            };
            let info = remote.start_upload(vault, job.operation_id, &bounds)?;
            if info.state != "open" {
                return Err(Stop::Failed(format!(
                    "the upload session is {}",
                    info.state
                )));
            }
            let session = Id::parse_hex(&info.session_id).map_err(|e| Stop::Failed(e.message))?;
            let version = job.version_id.unwrap_or_else(Id::random);
            self.journal
                .lock()
                .expect("journal")
                .set_prepared(job.id, version, session, &lens)
                .map_err(Stop::Failed)?;
            // Reconcile: the receipts decide which segments are confirmed.
            let receipts = remote.receipts(session)?;
            {
                let mut j = self.journal.lock().expect("journal");
                for seg in j.segments(job.id).map_err(Stop::Failed)? {
                    if seg.confirmed {
                        continue;
                    }
                    if let Some(r) = receipts.iter().find(|r| r.segment_index == seg.idx) {
                        if Some(r.object_id.clone()) == seg.object_id.map(|o| o.hex()) {
                            let digest = drive_archive::Digest::parse_hex(&r.digest)
                                .map_err(|e| Stop::Failed(e.message))?;
                            j.confirm(job.id, seg.idx, seg.object_id.unwrap(), r.length, &digest)
                                .map_err(Stop::Failed)?;
                        }
                    }
                }
            }
            self.set(job.id, &[job.state.as_str()], "transferring")?;
            job = self
                .journal
                .lock()
                .expect("journal")
                .job(job.id)
                .map_err(Stop::Failed)?
                .ok_or(Stop::Interrupted)?;
        }
        if job.state == "transferring" {
            self.transfer(&job, &meta, meter)?;
            self.set(job.id, &["transferring"], "publishing")?;
            job.state = "publishing".into();
        }
        if job.state == "publishing" {
            self.publish(&job, &mut meta)?;
        }
        Ok(())
    }

    /// Sends every segment without a receipt, from several workers.
    fn transfer(
        self: &Arc<Self>,
        job: &Job,
        meta: &Meta,
        meter: &Arc<JobMeter>,
    ) -> Result<(), Stop> {
        let session_id = job
            .session_id
            .ok_or(Stop::Failed("no upload session".into()))?;
        let key = self.version_key(job)?;
        let remote = Arc::new(self.metered_remote(meter.clone()).map_err(Stop::Network)?);
        let segment_bytes = self
            .session
            .lock()
            .expect("session")
            .as_ref()
            .map(|s| s.segment_bytes as u64)
            .ok_or(Stop::Network("no session".into()))?;
        let pending: Vec<_> = self
            .journal
            .lock()
            .expect("journal")
            .segments(job.id)
            .map_err(Stop::Failed)?
            .into_iter()
            .filter(|s| !s.confirmed)
            .collect();
        let queue = Mutex::new(pending.into_iter());
        let file = fs::File::open(&meta.source).map_err(|e| Self::changed(&e.to_string()))?;
        let errors: Mutex<Vec<Stop>> = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..MAX_WORKERS {
                scope.spawn(|| loop {
                    let done = || !errors.lock().expect("errors").is_empty() || meter.stopped();
                    if queue.lock().expect("queue").len() == 0 {
                        return;
                    }
                    let Some(_slot) = self.line.slot(job.id, true, segment_bytes, &done) else {
                        errors.lock().expect("errors").push(Stop::Interrupted);
                        return;
                    };
                    let Some(seg) = queue.lock().expect("queue").next() else {
                        return;
                    };
                    let r = self.send_segment(
                        job,
                        meta,
                        &file,
                        &key,
                        &remote,
                        session_id,
                        segment_bytes,
                        &seg,
                    );
                    if let Err(e) = r {
                        errors.lock().expect("errors").push(e);
                        return;
                    }
                });
            }
        });
        let mut errors = errors.into_inner().expect("errors");
        for first in [
            |e: &Stop| matches!(e, Stop::Blocked(_)),
            |e: &Stop| !matches!(e, Stop::Interrupted),
        ] {
            if let Some(i) = errors.iter().position(first) {
                return Err(errors.swap_remove(i));
            }
        }
        if let Some(e) = errors.pop() {
            return Err(e);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn send_segment(
        &self,
        job: &Job,
        meta: &Meta,
        file: &fs::File,
        key: &Identity,
        remote: &RemoteStore,
        session: Id,
        segment_bytes: u64,
        seg: &crate::journal::Segment,
    ) -> Result<(), Stop> {
        self.still(job.id, "transferring")?;
        Self::check_source(meta)?;
        let mut plain = vec![0u8; seg.plain_len as usize];
        file.read_exact_at(&mut plain, seg.idx * segment_bytes)
            .map_err(|e| Self::changed(&e.to_string()))?;
        Self::check_source(meta)?;
        let digest = drive_archive::Digest::of(&plain);
        if seg.plain_digest.is_some_and(|d| d != digest) {
            return Err(Self::changed(&format!(
                "segment {} differs from the journal",
                seg.idx
            )));
        }
        // The sealed bytes of an earlier attempt are gone: a new attempt
        // with a new object key and a fresh encryption operation.
        let sealed = seal_segment(key, &plain);
        let attempt = Id::random();
        let object = sealed.reference.object_id;
        self.journal
            .lock()
            .expect("journal")
            .record_attempt(job.id, seg.idx, &digest, attempt, object)
            .map_err(Stop::Failed)?;
        let receipt = remote.put_segment(session, seg.idx, attempt, object, &sealed.object)?;
        self.journal
            .lock()
            .expect("journal")
            .confirm(
                job.id,
                seg.idx,
                object,
                receipt.length,
                &sealed.reference.ciphertext_digest,
            )
            .map_err(Stop::Failed)?;
        self.faults.receipt();
        Ok(())
    }

    /// Reads the whole source again, builds the manifest from the journal
    /// and commits the version. After a restart, the outcome of an earlier
    /// commit is checked first.
    fn publish(self: &Arc<Self>, job: &Job, meta: &mut Meta) -> Result<(), Stop> {
        if let Some(md) = job.manifest_digest {
            let mut session = self.session.lock().expect("session");
            let s = session.as_mut().ok_or(Stop::Network("no session".into()))?;
            s.reload()?;
            if let Some(rev) = committed_at(s, &md) {
                drop(session);
                self.finish_upload(job, rev, meta, &md)?;
                return Ok(());
            }
        }
        let segments = self
            .journal
            .lock()
            .expect("journal")
            .segments(job.id)
            .map_err(Stop::Failed)?;
        if segments.iter().any(|s| !s.confirmed) {
            return Err(Stop::Failed("a segment has no receipt".into()));
        }
        Self::check_source(meta)?;
        let key = self.version_key(job)?;
        let window = self
            .session
            .lock()
            .expect("session")
            .as_ref()
            .map(|s| (s.window_bytes, s.segment_bytes as u64))
            .ok_or(Stop::Network("no session".into()))?;
        let file = fs::File::open(&meta.source).map_err(|e| Self::changed(&e.to_string()))?;
        let mut hasher = SourceHasher::new(window.0);
        let mut refs = Vec::new();
        let mut secrets = Vec::new();
        for seg in &segments {
            let mut plain = vec![0u8; seg.plain_len as usize];
            file.read_exact_at(&mut plain, seg.idx * window.1)
                .map_err(|e| Self::changed(&e.to_string()))?;
            let digest = drive_archive::Digest::of(&plain);
            if Some(digest) != seg.plain_digest {
                return Err(Self::changed(&format!(
                    "segment {} differs from what was sent",
                    seg.idx
                )));
            }
            hasher.update(&plain);
            refs.push(SegmentRef {
                object_id: seg.object_id.ok_or(Stop::Failed("no object".into()))?,
                ciphertext_length: seg.cipher_len.ok_or(Stop::Failed("no length".into()))?,
                ciphertext_digest: seg.cipher_digest.ok_or(Stop::Failed("no digest".into()))?,
            });
            secrets.push(SegmentSecret {
                plaintext_length: seg.plain_len,
                plaintext_digest: digest,
            });
        }
        Self::check_source(meta)?;
        let version = job.version_id.ok_or(Stop::Failed("no version".into()))?;
        let session_id = job.session_id.ok_or(Stop::Failed("no session".into()))?;
        let remote = self.device_remote().map_err(Stop::Network)?;
        let mut session = self.session.lock().expect("session");
        let s = session.as_mut().ok_or(Stop::Network("no session".into()))?;
        // The destination is looked at before a signature exists, so that a
        // job that blocks here can still be canceled. It differs from what
        // an earlier commit was made for only on a later head, which that
        // commit cannot follow: its manifest is dead.
        let node = Id::random();
        let place = |s: &Session, meta: &mut Meta| {
            let named = meta.name.clone();
            let op = destination(s, meta, node, version).inspect_err(|_| {
                let mut j = self.journal.lock().expect("journal");
                let _ = j.clear_manifest(job.id);
            })?;
            if meta.name != named {
                self.keep_meta(job, meta)?;
            }
            Ok::<_, Stop>(op)
        };
        place(s, meta)?;
        let (bytes, digest) = s
            .build_manifest(
                &key,
                version,
                refs,
                secrets,
                hasher.finish(),
                meta.fingerprint.mtime_ns,
                &meta.name,
            )
            .map_err(|e| Stop::Failed(e.message))?;
        // The manifest digest is the evidence that a commit was sent.
        self.journal
            .lock()
            .expect("journal")
            .set_manifest(job.id, &digest)
            .map_err(Stop::Failed)?;
        remote.put_manifest(session_id, &bytes)?;
        let staged = StagedVersion {
            version_id: version,
            manifest_digest: digest,
        };
        let mut attempt = 0;
        loop {
            let mut op = place(s, meta)?;
            op.manifest_digest = Some(digest);
            self.faults.point("before-commit");
            match s.commit(vec![op], std::slice::from_ref(&staged)) {
                Ok(rev) => {
                    self.faults.point("after-commit");
                    drop(session);
                    return self.finish_upload(job, rev, meta, &digest);
                }
                // Another writer moved the head: read it again and retry.
                Err(e) if e.message.contains("staleHead") && attempt < 3 => {
                    attempt += 1;
                    s.reload()?;
                }
                Err(e) => {
                    // The outcome may be unknown: the manifest decides.
                    if s.reload().is_ok() {
                        if let Some(rev) = committed_at(s, &digest) {
                            drop(session);
                            return self.finish_upload(job, rev, meta, &digest);
                        }
                    }
                    return Err(e.into());
                }
            }
        }
    }

    // -- Download ------------------------------------------------------------------

    fn partial_path(meta: &Meta, job: &Job) -> PathBuf {
        Path::new(&meta.dest).join(format!(".drive-partial-{}", job.operation_id.hex()))
    }

    fn run_download(self: &Arc<Self>, job: &Job, meter: &Arc<JobMeter>) -> Result<(), Stop> {
        let mut meta = self.meta(job)?;
        let digest = job
            .manifest_digest
            .ok_or(Stop::Failed("no pinned version".into()))?;
        let (secret, (key, manifest)) = {
            let session = self.session.lock().expect("session");
            let s = session.as_ref().ok_or(Stop::Network("no session".into()))?;
            version_secret(s, &digest, meta.revision).map_err(Stop::Failed)?
        };
        let final_path = Path::new(&meta.dest).join(&meta.name);
        let partial = Self::partial_path(&meta, job);
        let mut state = job.state.clone();
        if state == "queued"
            || state == "reconciling"
            || state == "waitingForNetwork"
            || state == "preparing"
        {
            self.set(job.id, &[state.as_str()], "preparing")?;
            // After a crash between the rename and the journal update, a
            // final file with the right digest completes the job.
            if final_path.exists() && !partial.exists() {
                return self.adopt_final(job, &meta, &final_path, &secret);
            }
            let have = fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
            let need = secret.size.saturating_sub(have.min(secret.size));
            if free_bytes(Path::new(&meta.dest)).is_some_and(|f| f < need) {
                return Err(Stop::Blocked(format!(
                    "full disk: {need} bytes are needed in {}; free space or choose another folder",
                    meta.dest
                )));
            }
            self.take_over(job, &mut meta, &partial, &secret)?;
            self.set(job.id, &["preparing"], "transferring")?;
            state = "transferring".into();
        }
        if state == "transferring" {
            self.fetch_all(job, &meta, &partial, &key, &manifest, &secret, meter)?;
            self.set(job.id, &["transferring"], "publishing")?;
            state = "publishing".into();
        }
        if state == "publishing" {
            return self.place(job, &meta, &partial, &final_path, &secret);
        }
        Ok(())
    }

    /// Copies the durable ranges of the partial file in the folder that the
    /// job was first queued for, checks each, and then drops that file. A
    /// range that does not verify is fetched again.
    fn take_over(
        &self,
        job: &Job,
        meta: &mut Meta,
        partial: &Path,
        secret: &drive_archive::model::ManifestSecret,
    ) -> Result<(), Stop> {
        let Some(old) = meta.moved_from.clone() else {
            return Ok(());
        };
        let from = fs::File::open(&old).ok();
        let to = open_partial(partial)?;
        let segments = self
            .journal
            .lock()
            .expect("journal")
            .segments(job.id)
            .map_err(Stop::Failed)?;
        let offsets = offsets(secret);
        for seg in segments.iter().filter(|s| s.confirmed) {
            self.still(job.id, "preparing")?;
            let mut plain = vec![0u8; seg.plain_len as usize];
            let at = offsets[seg.idx as usize];
            let good = from
                .as_ref()
                .is_some_and(|f| f.read_exact_at(&mut plain, at).is_ok())
                && Some(drive_archive::Digest::of(&plain)) == seg.plain_digest;
            if good {
                to.write_all_at(&plain, at)
                    .map_err(|e| write_problem(e, &meta.dest))?;
            } else {
                self.journal
                    .lock()
                    .expect("journal")
                    .not_durable(job.id, seg.idx)
                    .map_err(Stop::Failed)?;
            }
        }
        to.sync_all().map_err(|e| write_problem(e, &meta.dest))?;
        self.still(job.id, "preparing")?;
        meta.moved_from = None;
        self.keep_meta(job, meta)?;
        let _ = fs::remove_file(old);
        Ok(())
    }

    fn adopt_final(
        &self,
        job: &Job,
        meta: &Meta,
        final_path: &Path,
        secret: &drive_archive::model::ManifestSecret,
    ) -> Result<(), Stop> {
        let (_, digest, _) = check_file(final_path, secret)
            .map_err(|e| Stop::Blocked(format!("denied permission: {e}")))?;
        if digest == secret.file_digest {
            let mut j = self.journal.lock().expect("journal");
            return Self::placed(&mut j, job, meta);
        }
        Err(Stop::Blocked(format!(
            "name collision: {} exists with other content; it is never overwritten",
            final_path.display()
        )))
    }

    #[allow(clippy::too_many_arguments)]
    fn fetch_all(
        self: &Arc<Self>,
        job: &Job,
        meta: &Meta,
        partial: &Path,
        key: &Identity,
        manifest: &drive_archive::model::Manifest,
        secret: &drive_archive::model::ManifestSecret,
        meter: &Arc<JobMeter>,
    ) -> Result<(), Stop> {
        let file = open_partial(partial)?;
        let vault = manifest.vault_id;
        let source = self
            .metered_remote(meter.clone())
            .map_err(Stop::Network)?
            .remote_source_of(vault)?;
        let unit = secret.segments.first().map_or(1, |g| g.plaintext_length);
        let pending: Vec<_> = self
            .journal
            .lock()
            .expect("journal")
            .segments(job.id)
            .map_err(Stop::Failed)?
            .into_iter()
            .filter(|s| !s.confirmed)
            .collect();
        let offsets = offsets(secret);
        let queue = Mutex::new(pending.into_iter());
        let errors: Mutex<Vec<Stop>> = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..MAX_WORKERS {
                scope.spawn(|| loop {
                    let done = || !errors.lock().expect("errors").is_empty() || meter.stopped();
                    if queue.lock().expect("queue").len() == 0 {
                        return;
                    }
                    let Some(_slot) = self.line.slot(job.id, false, unit, &done) else {
                        errors.lock().expect("errors").push(Stop::Interrupted);
                        return;
                    };
                    let Some(seg) = queue.lock().expect("queue").next() else {
                        return;
                    };
                    let i = seg.idx as usize;
                    let r = (|| -> Result<(), Stop> {
                        self.still(job.id, "transferring")?;
                        let reference = &manifest.segments[i];
                        let object =
                            drive_archive::layout::object_key(&vault, &reference.object_id);
                        let plain = self.verified(job, &source, &object, seg.idx, |b| {
                            drive_archive::archive::Archive::open_segment(
                                b,
                                reference,
                                &secret.segments[i],
                                key,
                            )
                        })?;
                        file.write_all_at(&plain, offsets[i])
                            .and_then(|_| file.sync_data())
                            .map_err(|e| write_problem(e, &meta.dest))?;
                        // The range is durable only after its bytes were
                        // synced.
                        self.journal
                            .lock()
                            .expect("journal")
                            .durable(job.id, seg.idx)
                            .map_err(Stop::Failed)?;
                        self.faults.receipt();
                        Ok(())
                    })();
                    if let Err(e) = r {
                        errors.lock().expect("errors").push(e);
                        return;
                    }
                });
            }
        });
        let mut errors = errors.into_inner().expect("errors");
        for first in [
            |e: &Stop| matches!(e, Stop::Blocked(_)),
            |e: &Stop| !matches!(e, Stop::Interrupted),
        ] {
            if let Some(i) = errors.iter().position(first) {
                return Err(errors.swap_remove(i));
            }
        }
        if let Some(e) = errors.pop() {
            return Err(e);
        }
        file.set_len(secret.size)
            .and_then(|_| file.sync_all())
            .map_err(|e| Stop::Blocked(format!("full disk: {e}")))?;
        Ok(())
    }

    /// Reads one segment and opens it. When a replica gives bytes that do
    /// not verify, the next one is asked, a bounded number of times, and the
    /// job keeps which replica was damaged.
    fn verified<T>(
        &self,
        job: &Job,
        source: &RemoteSource,
        object: &str,
        segment: u64,
        open: impl Fn(&[u8]) -> drive_client::Result<T>,
    ) -> Result<T, Stop> {
        let limit = drive_archive::crypto::MAX_SEGMENT_CIPHERTEXT + 1024;
        let mut replica = 0;
        let mut damaged: Vec<String> = Vec::new();
        // Why another replica could not be asked.
        let mut away: Option<String> = None;
        loop {
            let read = match replica {
                0 => drive_archive::source::Source::get(source, object, limit),
                n => match source.get_replica(object, limit, n) {
                    Err(e) if e.kind == ErrorKind::Missing => Ok(None),
                    // The damage counts also while no other copy is in
                    // reach; the first source may give good bytes next.
                    Err(e) if e.kind == ErrorKind::Access => {
                        let what = format!(
                            "segment {segment} did not verify from {}",
                            damaged.last().map_or("", String::as_str)
                        );
                        self.incident(job.id, &what).map_err(Stop::Failed)?;
                        away = Some(format!("replica {n} is out of reach: {}", e.message));
                        Ok(None)
                    }
                    r => r,
                },
            };
            let Some(bytes) = read? else {
                if replica == 0 {
                    return Err(Stop::Failed(format!("segment {segment} is in no source")));
                }
                // No other replica: the damage may be from the way.
                replica = 0;
                continue;
            };
            let e = match open(&bytes) {
                Ok(v) if damaged.is_empty() => return Ok(v),
                Ok(v) => {
                    let what = format!(
                        "segment {segment} did not verify from {}; replica {replica} gave it",
                        damaged.join(", ")
                    );
                    self.incident(job.id, &what).map_err(Stop::Failed)?;
                    return Ok(v);
                }
                Err(e) => e.message,
            };
            eprintln!(
                "job {}: segment {segment} from replica {replica} did not verify: {e}",
                job.id
            );
            damaged.push(format!("replica {replica}"));
            if damaged.len() > INTEGRITY_RETRIES {
                // A copy that nobody could look at may still be good.
                if let Some(away) = away {
                    return Err(Stop::Network(format!(
                        "segment {segment} did not verify from {}, and {away}",
                        damaged.join(", ")
                    )));
                }
                return Err(Stop::Failed(format!(
                    "integrity: segment {segment} did not verify from any source: {} gave damaged bytes: {e}",
                    damaged.join(", ")
                )));
            }
            replica += 1;
        }
    }

    /// Adds to what the job list says went wrong on the way.
    fn incident(&self, job: i64, what: &str) -> Result<(), String> {
        let mut j = self.journal.lock().expect("journal");
        let before = j.job(job)?.map(|j| j.incident).unwrap_or_default();
        if before.contains(what) || before.len() > 1000 {
            return Ok(());
        }
        let all = if before.is_empty() {
            what.to_string()
        } else {
            format!("{before}; {what}")
        };
        j.set_incident(job, &all)
    }

    /// Checks the whole file, then renames it to the final name without
    /// replacing any entry, and syncs the folder.
    fn place(
        &self,
        job: &Job,
        meta: &Meta,
        partial: &Path,
        final_path: &Path,
        secret: &drive_archive::model::ManifestSecret,
    ) -> Result<(), Stop> {
        if !partial.exists() {
            if final_path.exists() {
                return self.adopt_final(job, meta, final_path, secret);
            }
            return Err(Stop::Failed("the partial file is gone".into()));
        }
        let (size, digest, bad) = check_file(partial, secret)
            .map_err(|e| Stop::Blocked(format!("denied permission: {e}")))?;
        if size != secret.size || digest != secret.file_digest {
            // Ranges whose verification is now uncertain are checked again.
            let mut j = self.journal.lock().expect("journal");
            for i in bad {
                j.not_durable(job.id, i).map_err(Stop::Failed)?;
            }
            j.transition(
                job.id,
                &["publishing"],
                "reconciling",
                "a range did not verify; it is fetched again",
            )
            .map_err(Stop::Failed)?;
            return Err(Stop::Interrupted);
        }
        // A cancel comes before the file is there or finds the job complete.
        let mut j = self.journal.lock().expect("journal");
        let state = j.job(job.id).map_err(Stop::Failed)?.map(|j| j.state);
        if state.as_deref() != Some("publishing") {
            return Err(Stop::Interrupted);
        }
        match fs::hard_link(partial, final_path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(Stop::Blocked(format!(
                    "name collision: {} exists; it is never overwritten",
                    final_path.display()
                )))
            }
            Err(e) => return Err(Stop::Blocked(format!("denied permission: {e}"))),
        }
        fs::remove_file(partial).map_err(|e| Stop::Blocked(format!("denied permission: {e}")))?;
        if let Some(dir) = final_path.parent() {
            fs::File::open(dir)
                .and_then(|d| d.sync_all())
                .map_err(|e| Stop::Blocked(format!("denied permission: {e}")))?;
        }
        self.faults.point("after-rename");
        Self::placed(&mut j, job, meta)
    }

    /// The file is in its place: records a name that the destination needed
    /// in the name map beside it, and completes the job.
    fn placed(j: &mut Journal, job: &Job, meta: &Meta) -> Result<(), Stop> {
        if let Some(reason) = &meta.mapped {
            drive_recover::restore::write_name_map(
                Path::new(&meta.dest),
                &[drive_recover::restore::MapEntry {
                    written_path: meta.name.clone(),
                    original_name: vault_name_of(&meta.source).as_bytes().to_vec(),
                    reason: reason.clone(),
                    original_location: None,
                }],
                &[meta.name.clone()].into(),
            )
            .map_err(|e| Stop::Blocked(format!("denied permission: the name map: {e}")))?;
        }
        if let Some(old) = &meta.moved_from {
            let _ = fs::remove_file(old);
        }
        j.complete(job.id, 0).map_err(Stop::Failed)
    }

    /// Completes an upload, then makes its derivatives or a job for them.
    /// Derivatives never hold up the upload: their failure only leaves the
    /// preview pending.
    fn finish_upload(
        &self,
        job: &Job,
        revision: u64,
        meta: &Meta,
        manifest: &drive_archive::Digest,
    ) -> Result<(), Stop> {
        self.finish(job, revision)?;
        if let Err(e) = self.derivatives_after_upload(manifest, meta) {
            eprintln!("derivatives of {}: {e}", meta.name);
        }
        Ok(())
    }

    fn finish(&self, job: &Job, revision: u64) -> Result<(), Stop> {
        self.journal
            .lock()
            .expect("journal")
            .complete(job.id, revision)
            .map_err(Stop::Failed)?;
        self.forget_version_key(job).map_err(Stop::Failed)?;
        self.save_state().map_err(Stop::Failed)?;
        Ok(())
    }
}

/// How often a segment that does not verify is read again
/// (TransferDefaults.integrityRetriesPerSegment).
const INTEGRITY_RETRIES: usize = 2;
/// How long the service keeps the session of an upload without activity, in
/// seconds (TransferDefaults.pausedUploadGraceDays).
const PAUSED_UPLOAD_GRACE: u64 = 30 * 86400;

/// The choices that fit the reason of a blocked job, beside trying again.
fn resolutions(job: &Job) -> &'static [&'static str] {
    let why = |start: &str| job.state == "blocked" && job.reason.starts_with(start);
    if job.direction == "download" {
        return match ["full disk", "name collision", "denied permission"]
            .into_iter()
            .any(why)
        {
            true => &["folder"],
            false => &[],
        };
    }
    if why("name collision with a folder") {
        &["keepBoth"]
    } else if why("name collision") {
        &["newVersion", "keepBoth"]
    } else if why("source changed") {
        &["restart"]
    } else {
        &[]
    }
}

/// The current version of a file, as an upload expects it.
fn current(n: &Node) -> Expects {
    Expects::Version(
        n.current_version()
            .map(|v| v.version_id.hex())
            .unwrap_or_default(),
    )
}

/// What an upload of `name` finds in the vault folder `dest` now.
fn found_at(s: &Session, dest: &str, name: &str) -> Expects {
    s.resolve(dest)
        .ok()
        .and_then(|f| s.child_map(f).get(name.as_bytes()).copied())
        .map(|id| &s.catalog.nodes[&id])
        .filter(|n| n.kind == NodeKind::File)
        .map_or(Expects::Nothing, current)
}

/// The file that a new version of `name` follows: the one with this name,
/// or else the one whose name looks alike, with what it holds now.
fn follow(s: &Session, dest: &str, name: &str) -> Result<(String, Expects), String> {
    let folder = s.resolve(dest).map_err(|e| e.message)?;
    let key = drive_archive::names::collision_key(name);
    let have = view::siblings(s, folder);
    let exact = have.iter().find(|x| x.1 == name.as_bytes());
    let Some((_, _, id, kind)) = exact.or_else(|| have.iter().find(|x| x.0 == key)) else {
        return Ok((name.to_string(), Expects::Nothing));
    };
    let n = &s.catalog.nodes[id];
    if *kind == NodeKind::Folder {
        return Err(format!("{} is a folder; it has no versions", n.name_text()));
    }
    Ok((n.name_text(), current(n)))
}

/// `name` when it is free in the folder, else the next numbered form of
/// `first`. A name that only looks alike stays exact.
fn free_name(s: &Session, folder: Id, name: &str, first: &str) -> String {
    let have = view::siblings(s, folder);
    if have.iter().any(|x| x.1 == name.as_bytes()) {
        let taken = have.into_iter().map(|x| x.0).collect();
        view::numbered(first, &taken)
    } else {
        name.to_string()
    }
}

/// The operation that puts a version where its job expects it. When the
/// destination holds something else, the job blocks and the owner decides.
fn destination(s: &Session, meta: &mut Meta, node: Id, version: Id) -> Result<Operation, Stop> {
    let parent = s
        .resolve(&meta.dest)
        .map_err(|e| Stop::Blocked(format!("missing destination: {}", e.message)))?;
    view::live_folder(s, parent)
        .map_err(|e| Stop::Blocked(format!("missing destination: {}: {}", meta.dest, e.message)))?;
    let have = view::siblings(s, parent);
    if let Some(Expects::Beside(first)) = &meta.expects {
        meta.name = free_name(s, parent, &meta.name, first);
    }
    let name = &meta.name;
    let clash = |what: String| Err(Stop::Blocked(format!("name collision: {what}")));
    let folder = |n: &str| {
        Err(Stop::Blocked(format!(
            "name collision with a folder: {n} is a folder in {}",
            meta.dest
        )))
    };
    let mut allowed: Vec<Vec<u8>> = meta.alike.iter().map(|n| n.clone().into_bytes()).collect();
    let there = have.iter().find(|x| x.1 == name.as_bytes());
    if there.is_some_and(|x| x.3 == NodeKind::Folder) {
        return folder(name);
    }
    let there = there.map(|x| &s.catalog.nodes[&x.2]);
    let file = match (&meta.expects, there) {
        (None | Some(Expects::Unseen), there) => there,
        (Some(Expects::Beside(_)), _) => {
            allowed = have.iter().map(|x| x.1.clone()).collect();
            None
        }
        (Some(Expects::Nothing), None) => None,
        (Some(Expects::Nothing), Some(_)) => {
            return clash(format!(
                "{name} came into {} after this upload was queued",
                meta.dest
            ))
        }
        (Some(e), Some(n)) if *e == current(n) => Some(n),
        (Some(Expects::Version(_)), Some(_)) => {
            return clash(format!(
                "{name} in {} has another version since this upload was queued",
                meta.dest
            ))
        }
        (Some(Expects::Version(_)), None) => {
            return clash(format!(
                "{name} left {} after this upload was queued",
                meta.dest
            ))
        }
    };
    let mut op = match file {
        Some(n) => Operation::new(OpKind::AddVersion, n.id),
        None => {
            let key = drive_archive::names::collision_key(name);
            if let Some((_, other, _, kind)) =
                have.iter().find(|x| x.0 == key && !allowed.contains(&x.1))
            {
                let other = String::from_utf8_lossy(other);
                if *kind == NodeKind::Folder {
                    return folder(&other);
                }
                return clash(format!("{name} and {other} look or fold alike"));
            }
            s.check_name(parent, name.as_bytes(), None, &allowed)
                .map_err(|e| Stop::Failed(e.message))?;
            let mut op = Operation::new(OpKind::CreateFile, node);
            op.parent_id = Some(parent);
            op.name = Some(name.as_bytes().to_vec());
            op.mtime_ns = Some(meta.fingerprint.mtime_ns);
            op
        }
    };
    op.version_id = Some(version);
    Ok(op)
}

/// A vault path in the one form that every view shows.
fn vault_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    format!("/{}", parts.join("/"))
}

/// The last name of a vault path.
fn vault_name_of(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

/// The name that a file from the vault gets in a local folder, by the rules
/// of its volume, and why it differs. A name that exists there stays: the
/// job blocks on it and replaces nothing.
fn written_name(dest: &Path, name: &str) -> Result<(String, Option<String>), String> {
    use drive_recover::destnames::{probe, Assigned, CollisionPolicy, FolderNames};
    use drive_recover::restore::NAME_MAP;
    let rules = probe(dest, false);
    let there: Vec<String> = fs::read_dir(dest)
        .map_err(|e| format!("{}: {e}", dest.display()))?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != NAME_MAP)
        .collect();
    let mut names = FolderNames::new(&rules, there);
    names.assign(NAME_MAP, None, CollisionPolicy::Skip, false);
    Ok(
        match names.assign(name, None, CollisionPolicy::Skip, false) {
            Assigned::Write { name, reason, .. } => (name, reason),
            Assigned::SkipExisting { name: written } => {
                let reason = (written != name).then(|| "destination name rules".to_string());
                (written, reason)
            }
        },
    )
}

/// The partial file of a download, readable by the user only.
fn open_partial(path: &Path) -> Result<fs::File, Stop> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(|e| Stop::Blocked(format!("denied permission: {}: {e}", path.display())))
}

fn write_problem(e: std::io::Error, dest: &str) -> Stop {
    if e.raw_os_error() == Some(libc::ENOSPC) {
        Stop::Blocked(format!("full disk: {dest}: {e}"))
    } else {
        Stop::Blocked(format!("denied permission: {e}"))
    }
}

/// Where each segment starts in the file.
fn offsets(secret: &drive_archive::model::ManifestSecret) -> Vec<u64> {
    secret
        .segments
        .iter()
        .scan(0u64, |at, g| {
            let o = *at;
            *at += g.plaintext_length;
            Some(o)
        })
        .collect()
}

/// Reads a whole file in order, a segment at a time: its size, its digest
/// and the segments that differ from the manifest.
fn check_file(
    path: &Path,
    secret: &drive_archive::model::ManifestSecret,
) -> std::io::Result<(u64, drive_archive::Digest, Vec<u64>)> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut whole = SourceHasher::new(u64::MAX);
    let mut bad = Vec::new();
    let mut buf = Vec::new();
    for (i, g) in secret.segments.iter().enumerate() {
        buf.clear();
        (&mut file).take(g.plaintext_length).read_to_end(&mut buf)?;
        if drive_archive::Digest::of(&buf) != g.plaintext_digest {
            bad.push(i as u64);
        }
        whole.update(&buf);
    }
    // Anything after the last segment changes the size and the digest.
    let mut rest = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut rest)?;
        if n == 0 {
            break;
        }
        whole.update(&rest[..n]);
    }
    let h = whole.finish();
    Ok((h.size, h.file_digest, bad))
}

struct PlannedFile {
    path: String,
    name: String,
    version: VersionEntry,
    folder: PathBuf,
}

/// What a folder download makes, folders before what they hold.
struct FolderPlan {
    folders: Vec<PathBuf>,
    files: Vec<PlannedFile>,
    mapped: Vec<drive_recover::restore::MapEntry>,
}

/// Plans the download of a folder into `dest`. The written names follow
/// the rules of the destination (RestoreNames); nothing that exists there
/// is touched.
fn plan_folder(catalog: &Catalog, node: &Node, dest: &Path) -> Result<FolderPlan, String> {
    use drive_recover::destnames::{probe, Assigned, CollisionPolicy, FolderNames};
    use drive_recover::restore::{MapEntry, NAME_MAP};
    let rules = probe(dest, false);
    let there: Vec<String> = fs::read_dir(dest)
        .map_err(|e| format!("{}: {e}", dest.display()))?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let write = |names: &mut FolderNames, name: &str| match names.assign(
        name,
        None,
        CollisionPolicy::KeepBoth,
        false,
    ) {
        Assigned::Write { name, reason, .. } => (name, reason),
        Assigned::SkipExisting { name } => (name, None),
    };
    let root = Some(node.id) == catalog.root;
    let wanted = if root {
        "Vault".into()
    } else {
        node.name_text()
    };
    let (name, _) = write(&mut FolderNames::new(&rules, there), &wanted);
    let top = dest.join(name);
    let mut plan = FolderPlan {
        folders: vec![top.clone()],
        files: Vec::new(),
        mapped: Vec::new(),
    };
    let mut work = vec![(node.id, top.clone())];
    while let Some((id, folder)) = work.pop() {
        let mut names = FolderNames::new(&rules, [NAME_MAP.to_string()]);
        for n in catalog.children(id) {
            if n.trashed.is_some() || n.purged || n.is_system() {
                continue;
            }
            if let Some(p) = n.name_problem() {
                return Err(format!("{}: {}", catalog.display_path(n.id), p.text()));
            }
            let (name, reason) = write(&mut names, &n.name_text());
            let to = folder.join(&name);
            if let Some(reason) = reason {
                plan.mapped.push(MapEntry {
                    written_path: to
                        .strip_prefix(&top)
                        .unwrap_or(&to)
                        .to_string_lossy()
                        .into_owned(),
                    original_name: n.name.clone(),
                    reason,
                    original_location: None,
                });
            }
            match (n.kind, n.current_version()) {
                (NodeKind::Folder, _) => {
                    plan.folders.push(to.clone());
                    work.push((n.id, to));
                }
                (NodeKind::File, Some(v)) => plan.files.push(PlannedFile {
                    path: catalog.display_path(n.id),
                    name,
                    version: v.clone(),
                    folder: folder.clone(),
                }),
                (NodeKind::File, None) => {}
            }
        }
    }
    Ok(plan)
}

/// The manifest secret and the version key of a pinned version.
fn version_secret(
    s: &Session,
    digest: &drive_archive::Digest,
    revision: u64,
) -> Result<
    (
        drive_archive::model::ManifestSecret,
        (Identity, drive_archive::model::Manifest),
    ),
    String,
> {
    let m = s
        .archive
        .manifest(digest, &s.history, revision)
        .map_err(|e| e.message)?;
    let key = s
        .archive
        .version_key(m, &s.device_keyring())
        .map_err(|e| e.message)?;
    let secret = m.manifest.open_secret(&key).map_err(|e| e.message)?;
    Ok((secret, (key, m.manifest.clone())))
}

/// Free bytes for this user on the file system of `dir`.
pub(crate) fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: statvfs writes into `st` for a valid NUL-terminated path.
    let r = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
    (r == 0).then(|| st.f_bavail as u64 * st.f_frsize as u64)
}

/// The revision that committed the version with this manifest, if any.
fn committed_at(s: &Session, manifest: &drive_archive::Digest) -> Option<u64> {
    s.catalog
        .nodes
        .values()
        .flat_map(|n| n.versions.iter())
        .find(|v| &v.manifest_digest == manifest)
        .map(|v| v.revision)
}

fn plain_lengths(size: u64, segment: u64) -> Vec<u64> {
    let count = size.div_ceil(segment);
    (0..count)
        .map(|i| (size - i * segment).min(segment))
        .collect()
}

/// Opens a saved kit, and tells whether it is protected.
fn read_kit(path: &Path, passphrase: Option<SecretString>) -> Result<(Kit, bool), String> {
    use drive_archive::kit::KitFile;
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    match (Kit::parse(&text).map_err(|e| e.message)?, passphrase) {
        (KitFile::Open(k), _) => Ok((k, false)),
        (protected, Some(p)) => Ok((protected.unlock(p).map_err(|e| e.message)?, true)),
        _ => Err("the kit is protected; give its passphrase".into()),
    }
}

fn write_kit(path: &Path, kit: &Kit, passphrase: Option<SecretString>) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(kit.render(passphrase, None).as_bytes())
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn plain_lengths_cover_the_file() {
        assert_eq!(super::plain_lengths(0, 10), Vec::<u64>::new());
        assert_eq!(super::plain_lengths(10, 10), vec![10]);
        assert_eq!(super::plain_lengths(25, 10), vec![10, 10, 5]);
    }
}
