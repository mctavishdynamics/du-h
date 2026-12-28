//! The daemon: it owns the keys, the journal and the transfers. A state
//! change of a job is visible only after the journal recorded it, and every
//! moving job resumes through reconciling after a restart.

use std::collections::{HashMap, HashSet};
use std::fs;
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
use drive_client::{seal_segment, Session, SourceHasher, StagedVersion, Store};
use drive_remote::http::Meter;
use drive_remote::{Backoff, RemoteSource, RemoteStore, VaultStore};
use drive_system::private::At;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::batch::Collision;
use crate::files::Source;
use crate::held::{unauthorized, Era};
use crate::journal::{Fingerprint, Forget, Job, Journal, Meta, NewDownload, TERMINAL};
use crate::keystore::{Opener, Under, Unlocked};
use crate::paths::{write_private, Paths};
use crate::place::put_in_place;
use crate::schedule::{JobMeter, Limits, Line, MAX_JOBS, MAX_WORKERS, SLOWEST};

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
pub(crate) enum Stop {
    /// The service or the network failed; the job waits and retries.
    Network(String),
    /// The service refused the account session; the job goes on by itself
    /// with a new one.
    SignedOut,
    /// A condition that needs a person.
    Blocked(String),
    /// A failure that retrying cannot fix.
    Failed(String),
    /// The user paused or canceled it, or the device locked.
    Interrupted,
}

/// How long the service keeps the session of an upload that rests, in
/// seconds (TransferDefaults.pausedUploadGraceDays).
const UPLOAD_GRACE: u64 = 30 * 86400;
/// How often a segment that does not verify is asked for again, each time
/// from the next replica.
const INTEGRITY_RETRIES: usize = 2;

/// The service has the change, and it is not in the recovery storage yet.
pub(crate) const SAVING: &str = "Saving recovery record";

impl From<ArchiveError> for Stop {
    fn from(e: ArchiveError) -> Self {
        match e.kind {
            ErrorKind::Access => Stop::Network(e.message),
            _ if unauthorized(&e) => Stop::SignedOut,
            ErrorKind::Authentication => Stop::Blocked(format!("refused grant: {}", e.message)),
            _ if e.message.contains("quotaExceeded") => {
                Stop::Blocked(format!("exceeded quota: {}", e.message))
            }
            // The account is suspended or closes, or that of the owner of a
            // shared folder does. A person resumes it when that ended.
            _ if ["accountSuspended", "accountClosing", "ownerStorageClosed"]
                .iter()
                .any(|c| e.message.contains(c)) =>
            {
                Stop::Blocked(e.message)
            }
            _ => Stop::Failed(e.message),
        }
    }
}

/// Test fault points of the daemon, in `DRIVE_DAEMON_FAULT`: `after-receipts=N`
/// exits after N receipts that this process recorded; `before-commit` and
/// `after-commit` exit around the commit of a version. `hold-after-manifest=P`
/// writes the file P there and goes on when it is gone. `patience=S` waits S
/// seconds for a change to become visible.
struct Faults {
    after_receipts: Option<u64>,
    points: Vec<String>,
    receipts: AtomicU64,
    patience: Option<Duration>,
    /// The hold is over: it happens once.
    held: AtomicBool,
}

impl Faults {
    fn from_env() -> Self {
        let text = crate::hook!("DRIVE_DAEMON_FAULT").unwrap_or_default();
        let mut f = Faults {
            after_receipts: None,
            points: Vec::new(),
            receipts: AtomicU64::new(0),
            held: AtomicBool::new(false),
            patience: None,
        };
        for p in text.split(',').filter(|p| !p.is_empty()) {
            if let Some(s) = p.strip_prefix("patience=") {
                f.patience = s.parse().ok().map(Duration::from_secs);
                continue;
            }
            match p.strip_prefix("after-receipts=") {
                Some(n) => f.after_receipts = n.parse().ok(),
                None => f.points.push(p.to_string()),
            }
        }
        f
    }

    fn point(&self, name: &str) {
        if self
            .points
            .iter()
            .any(|p| p.strip_prefix("panic-") == Some(name))
        {
            panic!("daemon fault point {name}");
        }
        let hold = |p: &String| Some(p.strip_prefix("hold-")?.split_once('=')?.1.to_string());
        let mut held = self
            .points
            .iter()
            .filter(|p| p.starts_with(&format!("hold-{name}=")));
        if let Some(path) = held.find_map(hold) {
            if !self.held.swap(true, Ordering::SeqCst) {
                let _ = fs::write(&path, name);
                while Path::new(&path).exists() {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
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
    /// Held while this process lives; a second daemon does not start.
    _alone: fs::File,
    /// Failed attempts to cancel sessions at the service, and the next one.
    fence_at: Mutex<(u32, Instant)>,
    /// Rings for those who listen to events.
    bell: Arc<crate::events::Bell>,
    journal: Mutex<Journal>,
    pub(crate) keys: Arc<Mutex<Option<Unlocked>>>,
    /// See `held` for how these change.
    pub(crate) session: Mutex<Option<Arc<Session>>>,
    pub(crate) era: Mutex<Era>,
    /// What this device keeps of the vault for the next unlock.
    pub(crate) kept: Mutex<crate::held::Kept>,
    /// The service did not answer the last read of the history.
    pub(crate) away: AtomicBool,
    /// A read of the vault took the place of another, or a lock removed it:
    /// memory waits to go back to the system.
    pub(crate) freed: AtomicBool,
    /// It refused this device at the last read of the history.
    pub(crate) denied: AtomicBool,
    /// A job lost the service: the next turn finds out whether it is away.
    look: AtomicBool,
    /// The account session that the service refused, until a new one works.
    pub(crate) refused: Mutex<Option<String>>,
    /// One renewal at a time: a refresh token works once.
    pub(crate) renewing: Mutex<()>,
    /// The opened metadata of jobs, dropped on lock.
    pub(crate) metas: Mutex<HashMap<i64, Arc<Meta>>>,
    wake: (Mutex<bool>, Condvar),
    pub(crate) segment_bytes: usize,
    /// The line that all transfers share, with the limits of the user.
    line: Arc<Line>,
    /// The jobs that run now, each with its meter.
    running: Mutex<HashMap<i64, Arc<JobMeter>>>,
    /// Failed attempts of waiting jobs and the time of the next one.
    retry: Mutex<HashMap<i64, (u32, Instant)>>,
    /// No job could start the last time, because the service was away.
    down: AtomicBool,
    /// The account session that open stores read before each request.
    pub(crate) token: Arc<Mutex<String>>,
    faults: Faults,
    /// The pairing that this new device asked for, until it ends.
    pairing: Mutex<Option<PendingPairing>>,
    /// The vault that this device joined last, and what the keyring said
    /// against it: the answer for whoever did not get it the first time.
    joined: Mutex<Option<(Id, Option<String>)>>,
    /// Takes processing jobs when idle: the headless client.
    pub worker: std::sync::atomic::AtomicBool,
    /// Its order and its counts.
    pub(crate) ward: Mutex<crate::worker::Ward>,
    /// Take every job as a headless worker does, until none is left; see
    /// `streaming_copies`.
    pub(crate) catching_up: AtomicBool,
    /// A processing job runs beside the scheduler.
    pub(crate) working: AtomicBool,
    /// When this client next looks for jobs that it made itself.
    pub(crate) own_work: Mutex<Instant>,
    /// Uploaded videos that are still here, by version.
    pub(crate) sources: Mutex<HashMap<Id, PathBuf>>,
    /// The verified source of the last job, for the next one of its version.
    pub(crate) kept_source: Mutex<Option<(Id, crate::media::Work)>>,
    /// What the content index of the search is doing.
    pub(crate) indexing: Mutex<crate::index::Indexing>,
    /// Opened manifests and the search index, dropped on lock.
    pub(crate) views: Mutex<drive_client::view::Views>,
    /// The sign-in that waits for the browser, or how the last one went.
    sign_in: Mutex<crate::account::SignIn>,
    /// Why the history of the vault cannot be trusted, until it verifies.
    pub(crate) warning: Mutex<Option<String>>,
    /// The local playback server, stopped on lock.
    pub(crate) player: Mutex<Option<crate::player::Player>>,
    /// Use the keyring when this computer has joined.
    use_keyring: AtomicBool,
    /// What the last look at the keyring found, and when.
    keyring: Mutex<(Option<Instant>, Option<crate::keyring::State>)>,
    /// The work beside the scheduler that runs now; see `beside`.
    pub(crate) beside: Mutex<HashSet<&'static str>>,
    /// When due previews are tried again, and when earlier ones are looked
    /// at.
    pub(crate) previews_at: Mutex<Instant>,
    pub(crate) remake_at: Mutex<Instant>,
    /// The downloads of the server from the web.
    pub(crate) fetches: Mutex<crate::fetches::Fetches>,
    /// Requests to upload that a stop cut in two; see `batch`.
    pub(crate) batches: Mutex<Vec<(i64, Vec<u8>)>>,
    /// The requests to upload that are being read, by the name of the caller.
    pub(crate) gathering: Mutex<HashMap<String, Arc<crate::batch::Gather>>>,
    /// Failed renewals of the account session, and the time of the next try.
    pub(crate) renew_at: Mutex<(u32, Instant)>,
    /// When the next automatic cleanup is due, in Unix seconds.
    pub(crate) cleanup_at: Mutex<u64>,
    /// What the desktop session is told; see `notify`.
    pub(crate) batch: Mutex<crate::notify::Batch>,
    pub(crate) notices: crate::notify::Notices,
    /// The import of an old vault, and the record of the last one.
    pub(crate) import: Mutex<crate::recovered::Import>,
    pub(crate) imported: Mutex<drive_remote::imported::Labels>,
    /// The restore of an old vault into a folder.
    pub(crate) restore: Mutex<crate::restored::Restore>,
    /// The vault as local files.
    pub(crate) files: crate::files::Files,
    /// What tells of the screen lock; see `screen`.
    pub(crate) screen: crate::screen::Screen,
    /// The recovery drill that runs.
    pub(crate) drill: Mutex<crate::drill::Running>,
    /// The data export of the account.
    pub(crate) export: Mutex<crate::hosting::Export>,
    /// The vault is being set aside: no request changes anything now.
    pub(crate) leaving: AtomicBool,
    /// The shared folders of this computer. Each has a daemon of its own
    /// below this one.
    pub(crate) shares: crate::shared::Shares,
    /// This shared folder left the computer: its threads end.
    pub(crate) ended: AtomicBool,
}

/// A pairing request of this device. Its keys live only in memory until
/// the grant is verified; a restart means pairing again.
struct PendingPairing {
    keys: drive_client::pairing::PairingKeys,
    request: Id,
    vault: Id,
    anchor: [u8; 32],
    settings: Settings,
    under: Under,
    label: String,
    /// The fingerprint that the owner types on another device.
    code: String,
    expires_at: u64,
}

impl Daemon {
    pub fn open(paths: Paths) -> Result<Arc<Self>, String> {
        let d = Self::open_below(paths, None)?;
        d.open_shares();
        Ok(d)
    }

    /// The daemon of one vault. That of a shared folder has a `parent`,
    /// which has the account session and the line of all transfers.
    pub(crate) fn open_below(
        paths: Paths,
        parent: Option<&Arc<Self>>,
    ) -> Result<Arc<Self>, String> {
        paths.prepare()?;
        // Before anything is touched: another daemon may be at work here.
        let alone = paths.lock()?;
        crate::kept::finish(&paths)?;
        let mut journal = Journal::open(&paths.journal())?;
        go_on_erasing(&paths, &mut journal)?;
        crate::account::upgrade(&paths)?;
        // Every moving job reconciles after a restart; paused, locked and
        // blocked jobs keep their state.
        journal.after_restart()?;
        journal.forget(Forget::Old)?;
        let batches = journal.batches()?;
        let segment_bytes = std::env::var("DRIVE_SEGMENT_BYTES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(drive_archive::crypto::MAX_SEGMENT_PLAINTEXT);
        crate::media::clean_scratch(&paths.state);
        let _ = fs::remove_dir_all(paths.opened());
        crate::files::clean(&paths);
        crate::drill::clean(&paths.drill())?;
        let limits = match fs::read(paths.limits()) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("limits: {e}"))?,
            Err(_) => Limits::default(),
        };
        let line = match parent {
            Some(p) => p.line.clone(),
            None => Line::new(limits),
        };
        Ok(Arc::new(Self {
            _alone: alone,
            fence_at: Mutex::new((0, Instant::now())),
            era: Mutex::new(Era::new(1, line.clone())),
            kept: Mutex::default(),
            away: AtomicBool::new(false),
            freed: AtomicBool::new(false),
            denied: AtomicBool::new(false),
            look: AtomicBool::new(false),
            refused: Mutex::default(),
            renewing: Mutex::default(),
            metas: Mutex::default(),
            worker: std::sync::atomic::AtomicBool::new(false),
            ward: Mutex::default(),
            catching_up: AtomicBool::new(false),
            working: AtomicBool::new(false),
            own_work: Mutex::new(Instant::now()),
            sources: Mutex::default(),
            kept_source: Mutex::default(),
            indexing: Mutex::default(),
            views: Mutex::default(),
            player: Mutex::new(None),
            warning: Mutex::new(None),
            sign_in: Mutex::default(),
            paths,
            bell: journal.bell(),
            journal: Mutex::new(journal),
            keys: Arc::default(),
            session: Mutex::new(None),
            wake: (Mutex::new(false), Condvar::new()),
            segment_bytes,
            line,
            running: Mutex::default(),
            retry: Mutex::default(),
            down: AtomicBool::new(false),
            token: Arc::default(),
            faults: Faults::from_env(),
            pairing: Mutex::new(None),
            joined: Mutex::default(),
            use_keyring: AtomicBool::new(false),
            keyring: Mutex::default(),
            files: Default::default(),
            leaving: AtomicBool::new(false),
            shares: crate::shared::Shares::below(parent),
            ended: AtomicBool::new(false),
            beside: Mutex::default(),
            batches: Mutex::new(batches),
            gathering: Mutex::default(),
            previews_at: Mutex::new(Instant::now()),
            remake_at: Mutex::new(Instant::now()),
            fetches: Mutex::default(),
            renew_at: Mutex::new((0, Instant::now())),
            cleanup_at: Mutex::default(),
            batch: Mutex::default(),
            notices: Default::default(),
            import: Mutex::default(),
            imported: Mutex::default(),
            restore: Mutex::default(),
            drill: Mutex::default(),
            export: Mutex::default(),
            screen: Default::default(),
        }))
    }

    /// Runs `f` on a thread of its own, one at a time of each name, so that
    /// the scheduler never waits for it. Tells whether it began.
    pub(crate) fn beside(
        self: &Arc<Self>,
        name: &'static str,
        f: impl FnOnce(&Arc<Self>) + Send + 'static,
    ) -> bool {
        struct Ended(Arc<Daemon>, &'static str);
        impl Drop for Ended {
            fn drop(&mut self) {
                self.0.beside.lock().expect("beside").remove(self.1);
            }
        }
        let free = self.beside.lock().expect("beside").insert(name);
        if free {
            let ended = Ended(self.clone(), name);
            std::thread::spawn(move || f(&ended.0));
        }
        free
    }

    pub(crate) fn in_states(&self, states: &[&str]) -> bool {
        let counts = self.journal.lock().expect("journal").counts();
        counts
            .unwrap_or_default()
            .iter()
            .any(|(s, _)| states.contains(&s.as_str()))
    }

    /// Whether a job runs that has not been taken down as ended.
    pub(crate) fn has_running(&self) -> bool {
        !self.running.lock().expect("running").is_empty()
    }

    pub(crate) fn fault(&self, name: &str) {
        self.faults.point(name);
    }

    /// The fault point of a receipt; see [`Faults`].
    pub(crate) fn count_receipt(&self) {
        self.faults.receipt();
    }

    pub(crate) fn journal(&self) -> std::sync::MutexGuard<'_, Journal> {
        self.journal.lock().expect("journal")
    }

    pub(crate) fn note(&self, name: &str) -> Value {
        let j = self.journal.lock().expect("journal");
        j.note(name).unwrap_or_default()
    }

    pub(crate) fn set_note(&self, name: &str, value: &Value) -> Result<(), String> {
        self.journal.lock().expect("journal").set_note(name, value)
    }

    /// Lets every waiting job try again now.
    pub(crate) fn go_on(&self) {
        self.retry.lock().expect("retry").clear();
        self.wake();
    }

    pub fn wake(&self) {
        let (lock, cvar) = &self.wake;
        *lock.lock().expect("wake") = true;
        cvar.notify_all();
        self.bell.ring();
    }

    pub(crate) fn settings(&self) -> Result<Settings, String> {
        let text = fs::read(self.paths.settings())
            .map_err(|_| "this device holds no vault; create or pair one".to_string())?;
        serde_json::from_slice(&text).map_err(|e| format!("settings: {e}"))
    }

    /// The vault of this computer, open or locked.
    pub(crate) fn vault_id(&self) -> Option<String> {
        self.settings().ok().map(|s| s.vault)
    }

    pub(crate) fn backoff() -> Backoff {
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

    pub(crate) fn read_token(settings: &Settings) -> Result<String, String> {
        crate::account::private_address(&settings.service)?;
        fs::read_to_string(&settings.token_file)
            .map(|t| t.trim().to_string())
            .map_err(|e| format!("the account session {}: {e}", settings.token_file.display()))
    }

    pub(crate) fn remote(
        settings: &Settings,
        device: Option<(Id, [u8; 32])>,
    ) -> Result<RemoteStore, String> {
        let mut r = RemoteStore::new(&settings.service, &Self::read_token(settings)?);
        r.backoff = Self::backoff();
        Ok(match device {
            Some((id, seed)) => r.with_device(id, &seed),
            None => r,
        })
    }

    /// Reads a renewed account session for every open store.
    pub(crate) fn use_token(&self) {
        let file = self.settings().map(|s| s.token_file);
        if let Some(t) = file.ok().and_then(|f| fs::read_to_string(f).ok()) {
            *self.token.lock().expect("token") = t.trim().to_string();
        }
        for d in self.shares.daemons() {
            d.use_token();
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
        self.remote_over(Arc::new(drive_remote::http::Native::metered(meter)))
    }

    /// The service as this device, over a transport.
    pub(crate) fn remote_over(
        &self,
        http: Arc<dyn drive_remote::http::Http>,
    ) -> Result<RemoteStore, String> {
        let settings = self.settings()?;
        let (device, seed) = self.read_keys(|k| {
            let d = &k.contents.device;
            let seed: [u8; 32] = hex::decode(&*d.device_seed)
                .ok()
                .and_then(|b| b.try_into().ok())
                .ok_or("the device seed")?;
            Ok((d.device(), seed))
        })?;
        let token = Self::read_token(&settings)?;
        let mut r = RemoteStore::with_http(&settings.service, &token, http)
            .share_token(self.token.clone())
            .with_device(device, &seed);
        r.backoff = Self::backoff();
        if let Some(p) = self.faults.patience {
            r.patience = p;
        }
        Ok(r)
    }

    // -- Commands ------------------------------------------------------------

    #[allow(clippy::too_many_arguments)] // The fields of one request.
    pub fn create_vault(
        &self,
        service: &str,
        token_file: &Path,
        label: &str,
        passphrase: SecretString,
        kit_out: &Path,
        kit_passphrase: Option<SecretString>,
        keyring: bool,
        name: Option<&str>,
        profile: Option<crate::profile::Chosen>,
    ) -> Result<Value, String> {
        if self.paths.keystore().exists() {
            return Err("this device already holds a vault".into());
        }
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        if let Some(n) = name {
            drive_archive::names::check(n.as_bytes())
                .map_err(|p| format!("{n:?} is no name for a vault: {}", p.text()))?;
        }
        crate::account::private_address(service)?;
        let settings = Settings {
            service: service.into(),
            token_file: token_file.into(),
            vault: String::new(),
        };
        self.same_passphrase(&passphrase)?;
        let remote = Self::remote(&settings, None)?;
        // A choice that does not hold is refused while nothing is made.
        if let Some(p) = &profile {
            let kinds = crate::profile::kinds(&remote)?;
            drive_remote::profile::check(p.id, p.agreed, &kinds, false).map_err(|e| e.message)?;
        }
        // The place of the kit is taken before the service makes a vault: a
        // vault without its kit is of no use to anybody.
        let kit = KitPlace::take(kit_out)?;
        self.forget_removal()?;
        let created = drive_client::create_vault(&remote, label, drive_client::system_clock)
            .map_err(|e| e.message)?;
        let protected = kit_passphrase.is_some();
        let pending = created.pending;
        let vault = created.state.vault_id.clone();
        let mut unlocked = Unlocked::create(
            &self.paths.keystore(),
            created.state,
            Under::Passphrase(passphrase.clone()),
        )?;
        unlocked.contents.kit = Some(crate::keystore::UntestedKit {
            text: created.kit.render(None, None),
            protected,
        });
        unlocked.save(&self.paths.keystore())?;
        write_private(
            &self.paths.settings(),
            &serde_json::to_vec(&Settings {
                vault: vault.clone(),
                ..settings
            })
            .expect("settings"),
        )?;
        let _ = fs::remove_file(self.paths.held());
        self.admit(&self.era(), unlocked)?;
        self.open_ring(Some(passphrase));
        // The vault is there and this device keeps the kit, so a file that
        // could not be written is no loss.
        kit.write(&created.kit, kit_passphrase).map_err(|e| {
            format!("the vault exists and this device keeps its kit; save it with `drive export-kit`: {e}")
        })?;
        self.adopt_import()?;
        let keyring = keyring.then(|| self.set_keyring(true).err());
        self.fresh().map_err(|e| e.message)?;
        // The vault is there: a name that was not saved can be given later.
        let named = name.map(|n| self.view("nameVault", &json!({ "name": n })));
        // So can the choice. Until then the vault shows that it waits.
        let chosen = profile.map(|p| self.set_profile(&p));
        Ok(
            json!({ "vault": vault, "profileWaits": !matches!(chosen, Some(Ok(_))),
                   "profileProblem": chosen.and_then(Result::err), "nameProblem": named.and_then(Result::err), "kit": kit_out.display().to_string(), "kitProtected": protected,
                   "keyringProblem": keyring.flatten(),
                   "pending": pending,
                   "recovery": if pending {
                       "Saving recovery record: the service has the vault and stores it as soon as it can; reopen the kit and verify it after that"
                   } else {
                       "created: export done; reopen the kit and verify it before you rely on it"
                   } }),
        )
    }

    pub fn unlock(&self, passphrase: SecretString) -> Result<Value, String> {
        if !self.paths.keystore().exists() && self.has_ring() {
            return self.unlock_ring(Opener::Passphrase(passphrase));
        }
        self.unlock_with(self.era(), Opener::Passphrase(passphrase))
    }

    pub(crate) fn unlock_with(&self, era: Era, with: Opener) -> Result<Value, String> {
        let typed = match &with {
            Opener::Passphrase(p) => Some(p.clone()),
            Opener::Key(_) => None,
        };
        let unlocked = Unlocked::open(&self.paths.keystore(), with)?;
        self.admit(&era, unlocked)?;
        // A lock since then has a mark of its own.
        if self.era().is(&era) {
            let _ = fs::remove_file(self.paths.held());
        }
        // The shared folders open also when this vault does not.
        self.open_ring(typed);
        {
            let mut j = self.journal.lock().expect("journal");
            for id in j.in_states(&["locked"])? {
                j.transition(id, &["locked"], "reconciling", "")?;
            }
        }
        self.remove_leftovers();
        let network = match self.fresh() {
            Err(e) if e.kind == ErrorKind::Removed => return Err(e.message),
            r => r.err().map(|e| e.message),
        };
        self.wake();
        Ok(json!({ "unlocked": true, "online": network.is_none(), "note": network }))
    }

    /// Lock evicts the keys and the decrypted catalog; work that needs
    /// them waits in the locked state. It never waits for the network.
    pub fn lock(&self) -> Result<Value, String> {
        self.lock_as(b"")
    }

    /// The same, with a word for who asked; see `screen`.
    pub(crate) fn lock_as(&self, by: &[u8]) -> Result<Value, String> {
        let staged = self.close_files();
        self.evict();
        // One that opened meanwhile found no keys and holds nothing.
        self.close_files();
        self.stop_playing();
        let waiting = {
            let mut j = self.journal.lock().expect("journal");
            let mut moving = crate::journal::RESUMABLE.to_vec();
            moving.push("queued");
            for id in j.in_states(&moving)? {
                j.transition(id, &moving, "locked", "the device is locked")?;
                self.stop_job(id);
            }
            j.in_states(&["locked"])?.len()
        };
        // The copies for other programs are decrypted files of this client.
        let _ = fs::remove_dir_all(self.paths.opened());
        write_private(&self.paths.held(), by)?;
        self.scratch_empties();
        Ok(json!({ "locked": true, "waiting": waiting, "staged": staged }))
    }

    /// An owner device removed this one, as the verified history says: its
    /// keys, its keyring entry and its caches go, with its jobs and what they
    /// did not finish. Files that it downloaded stay; they belong to the
    /// person. A stop in between only delays the rest to the next start.
    pub(crate) fn erase(&self) -> Result<(), String> {
        let vault = self.vault_id().unwrap_or_default();
        let marked = write_private(&self.paths.removed(), vault.as_bytes());
        // While the keys are here, the journal still says where they are.
        let partials: Vec<PathBuf> = {
            let ids = self.journal().partials().unwrap_or_default();
            ids.into_iter()
                .filter_map(|id| {
                    let job = self.find_job(id).ok()?;
                    let meta = self.meta(&job).ok()?;
                    let old = meta.moved_from.clone().map(PathBuf::from);
                    Some([Some(Self::partial_path(&meta, &job)), old])
                })
                .flatten()
                .flatten()
                .collect()
        };
        let locked = self.lock();
        for p in &partials {
            let _ = fs::remove_file(p);
        }
        let cleared = self.journal().clear();
        self.batches.lock().expect("batches").clear();
        *self.ward.lock().expect("ward") = Default::default();
        self.sources.lock().expect("sources").clear();
        self.kept_source.lock().expect("kept source").take();
        self.retry.lock().expect("retry").clear();
        self.denied.store(false, Ordering::SeqCst);
        self.away.store(false, Ordering::SeqCst);
        *self.refused.lock().expect("refused") = None;
        *self.warning.lock().expect("warning") = None;
        let gone = erase_files(&self.paths);
        self.wake();
        marked.and(locked.map(|_| ())).and(cleared).and(gone)
    }

    /// Before new keys are written: a removal was about the ones before.
    fn forget_removal(&self) -> Result<(), String> {
        match fs::remove_file(self.paths.removed()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("{}: {e}", self.paths.removed().display()))
            }
            _ => Ok(()),
        }
    }

    /// Replaces the unlock passphrase. The present one is asked for again:
    /// an unlocked computer that somebody finds does not give it away.
    pub fn change_passphrase(&self, old: SecretString, new: SecretString) -> Result<Value, String> {
        use age::secrecy::ExposeSecret;
        if new.expose_secret().is_empty() {
            return Err("the new passphrase is empty".into());
        }
        if !self.paths.keystore().exists() && self.has_ring() {
            self.ring_passphrase(Some(old), new)?;
            return Ok(json!({ "changed": true, "keyringProblem": null }));
        }
        // Deriving the keys is slow; it happens beside the lock command.
        let sealed = self.read_keys(|k| Ok(k.sealed_key()))?;
        sealed.check(old)?;
        let next = crate::keystore::NewKey::under(new.clone());
        self.change_keys(|k, _| {
            k.replace_key(next);
            Ok(())
        })?;
        // After this vault: its keys open the shared folders in any case.
        if self.has_ring() {
            self.ring_passphrase(None, new)?;
        }
        // The keyring holds the former key, which opens nothing any more.
        let problem = self
            .keyring_file()
            .exists()
            .then(|| self.set_keyring(true).err())
            .flatten();
        if problem.is_some() {
            let _ = crate::keyring::forget(&self.paths.keyring());
        }
        Ok(json!({ "changed": true, "keyringProblem": problem }))
    }

    /// Unlocks with the keyring, which may ask the person to open it.
    pub fn unlock_with_keyring(&self) -> Result<Value, String> {
        if self.behind_screen() {
            return Err(
                "the screen is locked, and the vault locks with it: open the screen, or type the \
                 passphrase"
                    .into(),
            );
        }
        let era = self.era();
        if !self.paths.keystore().exists() && self.has_ring() {
            return self.unlock_ring(crate::keyring::opener(&self.keyring_file(), true)?);
        }
        self.unlock_with(era, crate::keyring::opener(&self.paths.keyring(), true)?)
    }

    /// Lets the keyring of the session unlock this computer, or stops that.
    /// The passphrase always works.
    pub fn set_keyring(&self, on: bool) -> Result<Value, String> {
        let file = self.keyring_file();
        if on {
            let key = if self.paths.keystore().exists() || !self.has_ring() {
                self.read_keys(|k| Ok(k.key().clone_identity()))?
            } else {
                self.ring_key()?
            };
            crate::keyring::keep(&file, &key)?;
            // The way back is proven before anybody relies on it.
            if let Err(e) = crate::keyring::opener(&file, false) {
                let _ = crate::keyring::forget(&file);
                return Err(e);
            }
        } else {
            crate::keyring::forget(&file)?;
        }
        Ok(json!({ "keyring": on }))
    }

    /// Unlocks at the start of a session as soon as its keyring is open. It
    /// never causes a prompt, and never undoes the lock command.
    pub fn follow_keyring(&self) {
        loop {
            if self.is_open() || self.paths.held().exists() {
                crate::hooks::done("keyring");
                return;
            }
            let file = self.keyring_file();
            if file.exists() {
                let era = self.era();
                if let Ok(p) = crate::keyring::opener(&file, false) {
                    if self.paths.held().exists() {
                        crate::hooks::done("keyring");
                        return;
                    }
                    let ring = !self.paths.keystore().exists() && self.has_ring();
                    let opened = if ring {
                        self.unlock_ring(p)
                    } else {
                        self.unlock_with(era, p)
                    };
                    if let Err(e) = opened {
                        eprintln!("the keyring did not unlock the drive: {e}");
                    }
                    return;
                }
            }
            crate::hooks::done("keyring");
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
        json!({ "on": self.keyring_file().exists(), "state": k.1.map(|s| s.word()) })
    }

    /// The coverage of each storage target, as the service states it now.
    pub fn coverage(&self) -> Result<Value, String> {
        let c = self
            .device_remote()?
            .coverage(self.last()?.state.vault())
            .map_err(|e| e.message)?;
        serde_json::to_value(c).map_err(|e| e.to_string())
    }

    /// The present path of a folder that is known by its identifier.
    pub fn folder_path(&self, id: &str) -> Result<String, String> {
        let id = Id::parse_hex(id).map_err(|e| e.message)?;
        let s = self.last()?;
        let live =
            s.catalog.nodes.get(&id).is_some_and(|n| {
                n.kind == NodeKind::Folder && !n.purged && !s.catalog.in_trash(id)
            });
        if !live {
            return Err("the folder is no longer in the vault".into());
        }
        Ok(s.catalog.display_path(id))
    }

    /// Queues the upload of one file. When the folder has its name already,
    /// `rule` says what happens.
    pub fn upload(&self, source: &Path, dest: &str, rule: Collision) -> Result<Value, String> {
        self.upload_as(source, dest, None, rule, Vec::new())
    }

    fn upload_as(
        &self,
        source: &Path,
        dest: &str,
        name: Option<String>,
        rule: Collision,
        mut alike: Vec<String>,
    ) -> Result<Value, String> {
        if rule == Collision::Changed {
            return self.upload_all(&[source.into()], dest, rule, false, None);
        }
        let journal_key = { self.read_keys(|k| k.journal_key())? };
        let source = crate::batch::chosen(source)?;
        let meta =
            fs::symlink_metadata(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{}: {}", source.display(), crate::batch::LINK));
        }
        if !meta.is_file() {
            return Err(format!("{} is not a regular file", source.display()));
        }
        let mut name = match name {
            Some(n) => n,
            None => source
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("the file name is not UTF-8")?
                .to_string(),
        };
        drive_archive::names::check(name.as_bytes()).map_err(|p| {
            format!(
                "preflight: {name} cannot be uploaded: {}; rename it",
                p.text()
            )
        })?;
        // Without the vault at hand the job finds out when it publishes.
        let folder = match self.finding(dest) {
            Ok(s) => match s.resolve(dest) {
                Ok(id) if s.catalog.nodes[&id].kind != NodeKind::Folder => {
                    return Err(format!("{dest} is a file, not a folder"));
                }
                Ok(id) => Some((id, s)),
                Err(e) => return Err(e.message),
            },
            Err(_) => None,
        };
        if let Some((folder, s)) = &folder {
            let have = drive_client::view::siblings(s, *folder);
            if rule == Collision::KeepBoth {
                alike = beside(&have, &name);
            }
            let taken = have
                .iter()
                .any(|x| x.1 == name.as_bytes() && x.3 == NodeKind::File);
            match rule {
                Collision::KeepBoth if have.iter().any(|x| x.1 == name.as_bytes()) => {
                    let taken = have.into_iter().map(|x| x.0).collect();
                    name = drive_client::view::numbered(&name, &taken);
                }
                Collision::Ask if taken => {
                    return Err(format!(
                        "{}{name} is in {dest} already",
                        crate::batch::COLLISION
                    ));
                }
                Collision::Skip if taken => {
                    return Ok(json!({ "job": null, "skipped": [{
                        "path": source.display().to_string(),
                        "reason": "the folder has this name already",
                    }] }));
                }
                _ => {}
            }
        }
        let fingerprint = Fingerprint::of(&source).map_err(|e| e.to_string())?;
        let sealed = Journal::seal(
            &journal_key,
            &Meta {
                source: source.display().to_string(),
                dest: dest.into(),
                name,
                fingerprint,
                revision: 0,
                started: folder.as_ref().map(|f| f.1.head().0),
                beside: None,
                folder: folder.map(|f| f.0.hex()),
                collision: rule.queued(),
                alike,
                mapped: None,
                moved_from: None,
                origin: None,
            },
        );
        let jobs = self.journal().add_uploads(&[(sealed, meta.len())], None)?;
        self.wake();
        Ok(json!({ "job": jobs[0] }))
    }

    /// Queues the download of a file, of one version of it, or of everything
    /// in a folder, into a local folder. Each version is pinned and its
    /// manifest authenticated now, before anything is scheduled. What cannot
    /// be read is named in the answer and holds up nothing else.
    pub fn download(&self, what: &Value, dest: &Path) -> Result<Value, String> {
        let dest =
            drive_system::place::real(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        if !dest.is_dir() {
            return Err(format!("{} is not a folder", dest.display()));
        }
        let journal_key = self.read_keys(|k| k.journal_key())?;
        let s = self.asked(what)?;
        let node = item(&s, what)?;
        if node.kind == NodeKind::File {
            let version = version_of(node, &what["version"])?;
            let mut reason = None;
            let name = match what["as"].as_str() {
                Some(name) if one_name(name) => name.to_string(),
                _ => {
                    let (name, why) = local_name(node, &dest)?;
                    reason = why;
                    let current = node.current_version().map(|v| v.version_id);
                    if current == Some(version.version_id) {
                        name
                    } else {
                        of_revision(&name, version.revision)
                    }
                }
            };
            let file = PlannedFile {
                path: s.catalog.display_path(node.id),
                name,
                version: version.clone(),
                folder: dest,
                mapped: reason.map(|why| (node.name_text(), why)),
            };
            let job = new_download(&s, &journal_key, &file)?;
            let jobs = self.add_downloads(&[job])?;
            return Ok(json!({ "job": jobs[0] }));
        }
        let mut plan = plan_folder(&s.catalog, node, &dest)?;
        let mut jobs = Vec::new();
        for f in &plan.files {
            match new_download(&s, &journal_key, f) {
                Ok(j) => jobs.push(j),
                Err(e) => plan.skipped.push((f.path.clone(), e)),
            }
        }
        drop(s);
        let bytes: u64 = jobs.iter().map(|j| j.size).sum();
        self.fits(&dest, bytes)?;
        let top = plan.folders[0].clone();
        // A download that cannot start leaves no half of a folder.
        let made = (|| {
            for d in &plan.folders {
                fs::create_dir(d).map_err(|e| format!("{}: {e}", d.display()))?;
            }
            if !plan.mapped.is_empty() {
                let written = plan.mapped.iter().map(|m| m.written_path.clone()).collect();
                drive_recover::restore::write_name_map(&top, &plan.mapped, &written)
                    .map_err(|e| format!("the name map: {e}"))?;
            }
            self.add_downloads(&jobs)
        })();
        let jobs = made.inspect_err(|_| {
            for d in plan.folders.iter().rev() {
                let _ = fs::remove_file(d.join(drive_recover::restore::NAME_MAP));
                let _ = fs::remove_dir(d);
            }
        })?;
        Ok(
            json!({ "folder": top, "jobs": jobs, "bytes": bytes, "renamed": plan.mapped.len(),
                   "skipped": plan.skipped.iter().map(|(path, reason)| {
                       json!({ "path": path, "reason": reason })
                   }).collect::<Vec<_>>() }),
        )
    }

    /// Refuses a folder that does not fit beside the downloads that still
    /// write to the same file system.
    fn fits(&self, dest: &Path, bytes: u64) -> Result<(), String> {
        let device = |p: &Path| drive_system::disk::identity(p).map(|i| i.device).ok();
        let open: Vec<Job> = {
            let j = self.journal();
            let ids = j.in_states(&[
                "queued",
                "preparing",
                "transferring",
                "reconciling",
                "waitingForNetwork",
                "publishing",
                "paused",
                "blocked",
            ])?;
            ids.into_iter()
                .filter_map(|id| j.job(id).ok().flatten())
                .filter(|j| j.direction == "download")
                .collect()
        };
        let taken: u64 = open
            .iter()
            .filter_map(|job| Some((job, self.meta(job).ok()?)))
            .filter(|(_, m)| device(Path::new(&m.dest)) == device(dest))
            .map(|(job, _)| job.size.saturating_sub(job.done))
            .sum();
        match free_bytes(dest).map(|f| f.saturating_sub(taken)) {
            Some(free) if free < bytes => Err(format!(
                "full disk: the folder takes {} and {} are free in {}",
                crate::text::size(bytes),
                crate::text::size(free),
                dest.display()
            )),
            _ => Ok(()),
        }
    }

    /// Gives a job that waits for the person another folder or another name,
    /// and lets it go on with what is transferred already. The folder is in
    /// the vault for an upload and on this computer for a download.
    pub fn redirect(
        &self,
        id: i64,
        to: Option<&str>,
        name: Option<&str>,
        new_version: bool,
        keep_both: bool,
    ) -> Result<Value, String> {
        let job = self.find_job(id)?;
        if job.state != "blocked" {
            return Err(format!(
                "job {id} is {}; only a job that waits for you takes another place",
                job.state
            ));
        }
        if to.is_none() && name.is_none() && !new_version && !keep_both {
            return Err("name another folder or name, or make it a new version".into());
        }
        let old = self.meta(&job).map_err(|_| crate::held::LOCKED)?;
        let mut meta = Meta::clone(&old);
        if let Some(name) = name {
            meta.name = name.into();
        }
        if new_version {
            meta.collision = Collision::Version;
        }
        if job.direction == "upload" {
            drive_archive::names::check(meta.name.as_bytes())
                .map_err(|p| format!("{:?} is no name in the vault: {}", meta.name, p.text()))?;
            let s = self.last()?;
            if let Some(to) = to {
                meta.folder = Some(s.resolve(to).map_err(|e| e.message)?.hex());
                meta.dest = to.into();
            }
            if keep_both {
                let folder = match &meta.folder {
                    Some(id) => Id::parse_hex(id).map_err(|e| e.message)?,
                    None => s.resolve(&meta.dest).map_err(|e| e.message)?,
                };
                let taken: HashSet<String> = drive_client::view::siblings(&s, folder)
                    .into_iter()
                    .map(|x| x.0)
                    .collect();
                meta.alike.clear();
                if taken.contains(&drive_archive::names::collision_key(&meta.name)) {
                    meta.name = drive_client::view::numbered(&meta.name, &taken);
                }
            }
            // The person decided on what the folder holds now.
            meta.started = Some(s.head().0);
            destination(&s, &meta).map_err(|e| match e {
                Stop::Blocked(why) | Stop::Failed(why) | Stop::Network(why) => why,
                Stop::SignedOut | Stop::Interrupted => crate::held::LOCKED.into(),
            })?;
        } else {
            if !one_name(&meta.name) {
                return Err(format!("{:?} is no name for a file here", meta.name));
            }
            if let Some(to) = to {
                let to = drive_system::place::real(to).map_err(|e| format!("{to}: {e}"))?;
                if !to.is_dir() {
                    return Err(format!("{} is not a folder", to.display()));
                }
                meta.dest = to.display().to_string();
            }
            let there = Path::new(&meta.dest).join(&meta.name);
            if there.exists() {
                return Err(format!("{} exists already", there.display()));
            }
            if name.is_some_and(|n| n != old.name) {
                // The person chose this name, and not the rules of a folder.
                meta.mapped = None;
            }
            let (from, to) = (
                Self::partial_path(&old, &job),
                Self::partial_path(&meta, &job),
            );
            if from != to && fs::rename(&from, &to).is_err() && from.exists() {
                // Another file system: the job copies the good ranges. After
                // a move that did not get there, the first file has them.
                match &meta.moved_from {
                    Some(_) => {
                        let _ = fs::remove_file(&from);
                    }
                    None => meta.moved_from = Some(from.display().to_string()),
                }
            }
        }
        let sealed = Journal::seal(&self.read_keys(|k| k.journal_key())?, &meta);
        {
            let mut metas = self.metas.lock().expect("metas");
            if !self.journal().redirect(id, &sealed)? {
                return Err(format!("job {id} does not wait any more"));
            }
            metas.remove(&id);
        }
        self.retry.lock().expect("retry").remove(&id);
        self.wake();
        Ok(json!({ "job": id, "to": meta.dest, "name": meta.name }))
    }

    fn add_downloads(&self, list: &[NewDownload]) -> Result<Vec<i64>, String> {
        let ids = self.journal.lock().expect("journal").add_downloads(list)?;
        self.wake();
        Ok(ids)
    }

    /// Reads a version and checks every window of it, without keeping a
    /// byte. The answer says what is wrong with it, if anything is, and is
    /// kept. A check that something else cut short is no finding.
    pub fn verify(&self, what: &Value) -> Result<Value, String> {
        let (path, version, size, digest) = {
            let s = self.asked(what)?;
            let node = item(&s, what)?;
            let v = version_of(node, &what["version"])?.clone();
            let secret = version_secret(&s, &v.manifest_digest, v.revision)?.0;
            (
                s.catalog.display_path(node.id),
                v,
                secret.size,
                secret.file_digest,
            )
        };
        let mut whole = SourceHasher::new(u64::MAX);
        let mut at = 0;
        let mut problem = None;
        while at < size {
            match self.read_verified(&version, at, (size - at).min(8 << 20)) {
                Ok(b) if !b.is_empty() => {
                    whole.update(&b);
                    at += b.len() as u64;
                }
                Ok(_) => {
                    problem = Some("the version ends early".to_string());
                    break;
                }
                Err(e) => {
                    self.last()?;
                    if e.kind == ErrorKind::Access || unauthorized(&e) {
                        return Err(format!("the check did not end: {}", e.message));
                    }
                    problem = Some(e.message);
                    break;
                }
            }
        }
        if problem.is_none() && whole.finish().file_digest != digest {
            problem = Some("the whole file does not match its digest".into());
        }
        let done = self
            .journal
            .lock()
            .expect("journal")
            .checked(version.version_id, problem.clone())?;
        Ok(json!({ "path": path, "version": version.version_id.hex(),
                   "revision": version.revision, "size": size, "verifiedBytes": at,
                   "at": done.at,
                   "verified": problem.is_none(), "problem": problem }))
    }

    /// Makes a readable copy of a file for the program that opens it, in a
    /// private folder that the next lock or start empties. The answer names
    /// the job and the file, which is there when the job is complete.
    pub fn open_file(&self, what: &Value) -> Result<Value, String> {
        let dir = self.paths.opened().join(Id::random().hex());
        crate::paths::private_dir(&dir)?;
        let made = {
            let s = self.last()?;
            let node = item(&s, what)?;
            if node.kind != NodeKind::File {
                Err("a folder has no program; browse it".to_string())
            } else {
                local_name(node, &dir).map(|n| n.0)
            }
        }
        .and_then(|name| Ok((self.download(what, &dir)?, name)));
        match made {
            Ok((r, name)) => Ok(json!({ "job": r["job"], "file": dir.join(name) })),
            Err(e) => {
                let _ = fs::remove_dir(&dir);
                Err(e)
            }
        }
    }

    /// Queues an upload again whose source changed or that failed, or a
    /// download that failed: a new job with the file as it is now.
    pub fn restart(&self, id: i64) -> Result<Value, String> {
        let job = self.find_job(id)?;
        if !matches!(job.state.as_str(), "blocked" | "failed" | "canceled") {
            return Err(format!("job {id} is {}; it needs no restart", job.state));
        }
        let meta = self.meta(&job).map_err(|_| "the device is locked")?;
        if meta.origin.is_some() {
            return self.restart_own(&job, &meta);
        }
        if job.state == "blocked" {
            self.cancel(id)?;
        }
        if job.direction == "upload" {
            let folder = meta.folder.as_ref().and_then(|f| Id::parse_hex(f).ok());
            let to = match folder {
                Some(f) => self.last()?.catalog.display_path(f),
                None => meta.dest.clone(),
            };
            return self.upload_as(
                Path::new(&meta.source),
                &to,
                Some(meta.name.clone()),
                meta.collision,
                meta.alike.clone(),
            );
        }
        let version = job.version_id.ok_or("no pinned version")?;
        let s = self.last()?;
        let node = s
            .catalog
            .nodes
            .values()
            .find(|n| n.versions.iter().any(|v| v.version_id == version))
            .ok_or("this version is no longer in the vault")?;
        let what = json!({ "id": node.id.hex(), "version": version.hex(), "as": meta.name });
        self.download(&what, Path::new(&meta.dest))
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
        self.same_passphrase(&passphrase)?;
        self.use_keyring.store(false, Ordering::Relaxed);
        let under = Under::Passphrase(passphrase);
        let r = self.ask_to_join(service, token_file, label, under, capabilities, None)?;
        self.use_keyring.store(keyring, Ordering::Relaxed);
        Ok(r)
    }

    /// As [`Self::pair`], for the vault of the account or for a shared one.
    pub(crate) fn ask_to_join(
        &self,
        service: &str,
        token_file: &Path,
        label: &str,
        under: Under,
        capabilities: u64,
        vault: Option<Id>,
    ) -> Result<Value, String> {
        use drive_client::pairing::{fingerprint, PairingKeys};
        if self.paths.keystore().exists() {
            return Err("this device already holds a vault".into());
        }
        crate::account::private_address(service)?;
        // One that was asked for before helps nobody any more, and would
        // stand beside this one on the owner device.
        self.pair_cancel()?;
        *self.joined.lock().expect("joined") = None;
        let settings = Settings {
            service: service.into(),
            token_file: token_file.into(),
            vault: String::new(),
        };
        let keys = PairingKeys::generate();
        let remote = Self::remote(&settings, Some((keys.device_id, *keys.signing.seed())))?;
        let created = remote
            .create_pairing(&drive_protocol::CreatePairing {
                vault_id: vault.map(|v| v.hex()),
                device_id: keys.device_id.hex(),
                signing_key: hex::encode(keys.signing.public()),
                unwrap_recipient: keys.unwrap_recipient(),
                platform: std::env::consts::OS.into(),
                capabilities,
                code_version: drive_client::pairing::CODE_VERSION,
            })
            .map_err(|e| e.message)?;
        let (bootstrap, _) = drive_archive::model::Bootstrap::open(&created.bootstrap)
            .map_err(|e| format!("the bootstrap from the service: {}", e.message))?;
        let request = Id::parse_hex(&created.request_id).map_err(|e| e.message)?;
        let asked = vault;
        let vault = Id::parse_hex(&created.vault_id).map_err(|e| e.message)?;
        if asked.is_some_and(|a| a != vault) {
            return Err("the service answered for another vault".into());
        }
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
            under,
            label: label.into(),
            code: code.clone(),
            expires_at: created.expires_at,
        });
        Ok(json!({
            "request": request.hex(),
            "fingerprint": code,
            "expiresAt": created.expires_at,
            "note": "type this code on a device with full access; this device trusts the vault key it received on first contact and pins it",
        }))
    }

    /// On a new device: checks the outcome; after an approval it verifies
    /// the grant against the pinned trust anchor and keeps the keys.
    pub fn pair_status(&self) -> Result<Value, String> {
        let mut pending = self.pairing.lock().expect("pairing");
        let Some(p) = pending.as_ref() else {
            drop(pending);
            return self.joined();
        };
        let remote = Self::remote(
            &p.settings,
            Some((p.keys.device_id, *p.keys.signing.seed())),
        )?;
        let info = match remote.get_pairing(p.request) {
            Ok(i) => i,
            // The request lives on while the network does not.
            Err(e)
                if e.kind == ErrorKind::Access && drive_client::system_clock() < p.expires_at =>
            {
                return Ok(json!({ "state": "pending", "expiresAt": p.expires_at,
                                  "problem": e.message }));
            }
            Err(e) => return Err(e.message),
        };
        match info.state.as_str() {
            "pending" => return Ok(json!({ "state": "pending", "expiresAt": p.expires_at })),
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
        self.forget_removal()?;
        let unlocked = Unlocked::create(&self.paths.keystore(), state, p.under.clone())?;
        let typed = match &p.under {
            Under::Passphrase(p) => Some(p.clone()),
            Under::Key(_) => None,
        };
        write_private(
            &self.paths.settings(),
            &serde_json::to_vec(&Settings {
                vault: p.vault.hex(),
                ..p.settings.clone()
            })
            .expect("settings"),
        )?;
        // From here on the device has joined, whatever the rest says.
        *self.joined.lock().expect("joined") = Some((p.vault, None));
        *pending = None;
        drop(pending);
        let _ = fs::remove_file(self.paths.held());
        self.admit(&self.era(), unlocked)?;
        self.faults.point("joined");
        self.open_ring(typed);
        if self.use_keyring.swap(false, Ordering::Relaxed) {
            if let Err(e) = self.set_keyring(true) {
                if let Some(j) = self.joined.lock().expect("joined").as_mut() {
                    j.1 = Some(e);
                }
            }
        }
        let answer = self.joined();
        self.wake();
        answer
    }

    /// What this device says after it joined. It says it again to a client
    /// that asks again, because an answer can be lost and these words must not.
    fn joined(&self) -> Result<Value, String> {
        let joined = self.joined.lock().expect("joined").clone();
        let mine = self.read_keys(|k| Ok(k.contents.device.vault()));
        let Some((_, problem)) = joined.filter(|j| mine.as_ref() == Ok(&j.0)) else {
            return Err("no pairing is in progress; start one with pair".into());
        };
        let head = self.fresh().map_err(|e| e.message)?.head().0;
        Ok(
            json!({ "state": "paired", "keyringProblem": problem, "head": head,
                   "firstSight": drive_client::pairing::FIRST_SIGHT }),
        )
    }

    /// On a new device: gives up the pairing that it asked for and withdraws
    /// the request, beside this answer. Without the service the request ends
    /// by itself, and an approval helps nobody, because its keys are gone.
    pub fn pair_cancel(&self) -> Result<Value, String> {
        let had = self.pairing.lock().expect("pairing").take();
        self.use_keyring.store(false, Ordering::Relaxed);
        let canceled = had.is_some();
        if let Some(p) = had {
            std::thread::spawn(move || {
                let device = Some((p.keys.device_id, *p.keys.signing.seed()));
                let withdrawn = Self::remote(&p.settings, device).and_then(|r| {
                    let decision = drive_protocol::DecidePairing {
                        decision: "withdraw".into(),
                        grant_id: None,
                        access_epoch: None,
                        envelope: None,
                    };
                    r.decide_pairing(p.request, &decision)
                        .map_err(|e| e.message)
                });
                if let Err(e) = withdrawn {
                    eprintln!("the pairing request was not withdrawn: {e}");
                }
            });
        }
        Ok(json!({ "canceled": canceled }))
    }

    pub(crate) fn sign_in_state(&self) -> std::sync::MutexGuard<'_, crate::account::SignIn> {
        self.sign_in.lock().expect("sign-in")
    }

    pub fn pairings(&self) -> Result<Value, String> {
        self.reading(|s, remote| {
            let list = remote
                .list_pairings(s.state.vault())
                .map_err(|e| e.message)?;
            let list = list
                .iter()
                .map(|p| drive_remote::pairing_shown(p, (s.clock)()));
            Ok(json!({ "pairings": list.collect::<Vec<_>>() }))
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
            let info = remote.get_pairing(request).map_err(|e| e.message)?;
            if info.member.is_some() {
                // The role comes from the invitation, never from here.
                let grant = drive_remote::sharing::approve_member(s, remote, request, code, label)
                    .map_err(|e| e.message)?;
                return Ok(json!({ "state": "approved", "device": info.device_id,
                                  "grant": grant.hex(), "person": true }));
            }
            let given = caps.unwrap_or(info.capabilities & drive_client::pairing::PAIRABLE);
            let grant = drive_remote::approve_pairing(s, remote, request, code, label, caps)
                .map_err(|e| e.message)?;
            Ok(
                json!({ "state": "approved", "device": info.device_id, "grant": grant.hex(),
                       "capabilities": drive_archive::model::caps::names(given) }),
            )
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
        self.reading(|s, remote| {
            let list = remote.devices(s.state.vault()).map_err(|e| e.message)?;
            let list = drive_remote::one_per_device(list);
            let workers = Self::workers_shown(s, remote);
            Ok(json!({ "devices": list.iter().map(|d| {
                let label = s.open_with_catalog(&d.label, 4096)
                    .ok()
                    .map(|l| {
                        drive_client::sharing::Label::parse(&String::from_utf8_lossy(&l)).shown()
                    });
                json!({ "device": d.device_id, "label": label, "state": d.state,
                        "capabilities": drive_archive::model::caps::names(d.capabilities),
                        "lastSeen": d.last_seen, "thisDevice": d.device_id == s.state.device_id,
                        "worker": workers[&d.device_id] })
            }).collect::<Vec<_>>() }))
        })
    }

    /// A change of the tree: mkdir, rename, move, trash or untrash. It is
    /// one signed revision, published before the call returns.
    /// What comes back from the trash can go into the folder `arg`, or beside
    /// what has its name with `keep_both`.
    pub fn tree(
        &self,
        op: &str,
        path: &str,
        arg: Option<&str>,
        keep_both: bool,
    ) -> Result<Value, String> {
        self.owner_session(|s, _| {
            let second = || arg.ok_or_else(|| format!("{op} needs a second argument"));
            match op {
                "mkdir" => {
                    s.mkdir(path).map_err(|e| e.message)?;
                }
                "rename" => s.rename(path, second()?).map_err(|e| e.message)?,
                "move" => s.move_to(path, second()?).map_err(|e| e.message)?,
                "trash" => s.trash(path).map_err(|e| e.message)?,
                "untrash" => {
                    let id = s.resolve_trashed(path).map_err(|e| e.message)?;
                    let mut req = json!({ "id": id.hex(), "keepBoth": keep_both });
                    if let Some(to) = arg {
                        let folder = s.resolve(to).map_err(|e| e.message)?;
                        req["folder"] = folder.hex().into();
                    }
                    let mut views = drive_client::view::Views::default();
                    views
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
    /// reads the head first and saves the device state after.
    pub fn view(&self, op: &str, req: &Value) -> Result<Value, String> {
        let mut answer = self.plain_view(op, req)?;
        if op == "versions" {
            self.mark_imported(&mut answer);
        }
        if op == "search" {
            answer["index"] = self.indexing();
        }
        Ok(answer)
    }

    fn plain_view(&self, op: &str, req: &Value) -> Result<Value, String> {
        const CHANGES: &[&str] = &[
            "newFolder",
            "newFolders",
            "nameVault",
            "renameItem",
            "moveItem",
            "trashItem",
            "untrashItem",
            "purgeItem",
            "restoreItemVersion",
            "placeFolder",
        ];
        let known = |r: Result<Option<Value>, ArchiveError>| {
            r.map_err(|e| e.message)?
                .ok_or_else(|| format!("unknown view {op}"))
        };
        if CHANGES.contains(&op) {
            // The shared views are not held while the service is asked.
            return self.owner_session(|s, remote| {
                let before = match op {
                    "purgeItem" => crate::maintenance::purged(s),
                    _ => HashSet::new(),
                };
                let r = known(drive_client::view::Views::default().answer(s, op, req))?;
                if op == "purgeItem" {
                    crate::maintenance::drop_previews(s, remote, &before);
                }
                Ok(r)
            });
        }
        if !VIEW_READS.contains(&op) {
            return Err(format!("unknown view {op}"));
        }
        // In this order a lock that comes now still drops what this keeps.
        let mut views = self.views.lock().expect("views");
        let s = self.last()?;
        let mut answer = known(views.look(&s, op, req))?;
        if let Some(list) = match op {
            "folder" | "search" | "recent" => answer["entries"].as_array_mut(),
            "versions" => answer["versions"].as_array_mut(),
            "holds" => answer["holds"].as_array_mut(),
            _ => None,
        } {
            // What this device read back itself, for the evidence.
            let j = self.journal.lock().expect("journal");
            for e in list {
                let version = e["version"].as_str().and_then(|v| Id::parse_hex(v).ok());
                if let Some(c) = version.and_then(|v| j.check_of(v)) {
                    e["checked"] =
                        json!({ "at": c.at, "ok": c.problem.is_none(), "problem": c.problem });
                }
            }
        }
        Ok(answer)
    }

    /// Proves a saved kit: it must open this vault and restore a probe from
    /// storage by itself. Only then is recovery ready.
    ///
    /// The first read goes through the service. With a read path to a storage
    /// root, another process then reads each root with the kit alone.
    pub fn test_kit(&self, path: &Path, passphrase: Option<SecretString>) -> Result<Value, String> {
        let (kit, _) = read_kit(path, passphrase)?;
        self.prove_kit(kit)
    }

    pub(crate) fn prove_kit(&self, kit: Kit) -> Result<Value, String> {
        let text = zeroize::Zeroizing::new(kit.render(None, None));
        let probe = self.owner_session(|s, _| {
            s.check_kit(&kit).map_err(|e| e.message)?;
            s.ensure_probe().map_err(|e| e.message)?;
            drive_client::recovery::round_trip(
                kit,
                vec![s.store.recovery_source(true).map_err(|e| e.message)?],
                &Session::probe_path(),
                &s.probe_bytes(),
            )
            .map_err(|e| e.message)?;
            // What an earlier test read from a root does not count any more.
            s.state.kit_opened(false);
            Ok(s.probe_bytes())
        })?;
        self.kit_against_roots(&text, &probe)
    }

    /// Finishes a test of a kit that opened the vault through the service.
    pub(crate) fn kit_against_roots(&self, kit: &str, probe: &[u8]) -> Result<Value, String> {
        let alone = self.read_roots(kit, probe)?;
        let done = self.owner_session(|s, _| {
            s.state.kit_opened(alone);
            Ok(json!({ "recovery": "recovery-ready",
                       "recoveryRead": if alone { "independent" } else { "service" },
                       "note": drive_client::recovery::kit_text(alone) }))
        })?;
        // The owner has a file that works: the device keeps no kit from now on.
        if let Some(k) = self.keys.lock().expect("keys").as_mut() {
            if k.contents.kit.take().is_some() {
                k.save(&self.paths.keystore())?;
            }
        }
        Ok(done)
    }

    /// Writes the first kit again, for an owner who lost the file before the
    /// test of it.
    pub fn export_kit(
        &self,
        out: &Path,
        passphrase: Option<SecretString>,
    ) -> Result<Value, String> {
        let kept = self.read_keys(|k| Ok(k.contents.kit.clone()))?.ok_or(
            "this device keeps no copy of the kit: it was tested, or another device made the \
             vault. Copy the saved file, or make a new key with `drive recovery-key begin`",
        )?;
        if kept.protected && passphrase.is_none() {
            return Err(KIT_PROTECTED.into());
        }
        let drive_archive::kit::KitFile::Open(kit) =
            Kit::parse(&kept.text).map_err(|e| e.message)?
        else {
            return Err("the kept kit is damaged".into());
        };
        let protected = passphrase.is_some();
        KitPlace::take(out)?.write(&kit, passphrase)?;
        Ok(json!({ "kit": out.display().to_string(), "kitProtected": protected }))
    }

    /// What the owner has to decide on a history that forks or lost its end.
    pub fn history(&self) -> Result<Value, String> {
        let (store, state) = self.unread()?;
        drive_client::resolve::overview(&store, &state, drive_client::system_clock)
            .map_err(|e| e.message)
    }

    /// Signs the decision of the owner, with the words that confirm it.
    pub fn resolve_history(&self, keep: &str, lost: &Value, typed: &str) -> Result<Value, String> {
        use drive_client::resolve::{resolve_history, Head};
        let keep = drive_archive::Digest::parse_hex(keep).map_err(|e| e.message)?;
        let lost = Head::of(lost).map_err(|e| e.message)?;
        let clock = drive_client::system_clock;
        let s = self
            .settled(|store, state| {
                let save = Some(self.save_state());
                resolve_history(store, state, clock, keep, lost, typed, save)
            })
            .map_err(|e| e.message)?;
        Ok(json!({ "head": s.head().0 }))
    }

    /// The recovery keys of the vault, and a change that is not finished.
    pub fn recovery_key(&self) -> Result<Value, String> {
        self.owner_session(|s, _| s.recovery_overview().map_err(|e| e.message))
    }

    /// Makes a new recovery key and writes its kit. The vault does not
    /// change until the saved file was opened by [`Self::finish_recovery_key`].
    pub fn begin_recovery_key(
        &self,
        out: &Path,
        passphrase: Option<SecretString>,
    ) -> Result<Value, String> {
        self.owner_session(|s, remote| {
            let c = remote.coverage(s.state.vault()).map_err(|e| e.message)?;
            let at = c.targets.iter().map(|t| t.location.clone()).collect();
            let replaced = s.state.recovery_change.is_some();
            let kit = s.begin_recovery_change(at).map_err(|e| e.message)?;
            let protected = passphrase.is_some();
            KitPlace::take(out)?.write(&kit, passphrase)?;
            Ok(
                json!({ "kit": out.display().to_string(), "epoch": kit.recovery_epoch,
                       "kitProtected": protected, "replaced": replaced }),
            )
        })
    }

    /// Opens the saved new kit, covers the history with its key, restores
    /// with it alone, and retires the old key. It goes on where an earlier
    /// call stopped.
    pub fn finish_recovery_key(
        &self,
        path: &Path,
        passphrase: Option<SecretString>,
    ) -> Result<Value, String> {
        if self.owner_session(|s, _| Ok(s.state.recovery_change.is_some()))? {
            let (kit, _) = read_kit(path, passphrase.clone())?;
            self.owner_session(|s, _| s.test_recovery_kit(&kit).map_err(|e| e.message))?;
        }
        // In parts, so that transfers go on in between.
        while self
            .owner_session(|s, _| s.continue_recovery_change(50).map_err(|e| e.message))?
            .outstanding
            > 0
        {}
        let (kit, _) = read_kit(path, passphrase)?;
        let text = zeroize::Zeroizing::new(kit.render(None, None));
        let probe = self.owner_session(|s, _| {
            s.finish_recovery_change(Some(kit)).map_err(|e| e.message)?;
            Ok(s.probe_bytes())
        })?;
        self.kit_against_roots(&text, &probe)
    }

    pub fn cancel_recovery_key(&self) -> Result<Value, String> {
        self.owner_session(|s, _| {
            if s.state.recovery_change.is_none() {
                return Err("no new recovery key waits here; there is nothing to give up".into());
            }
            s.cancel_recovery_change().map_err(|e| e.message)?;
            Ok(json!({ "canceled": true }))
        })
    }

    /// Asks an owner device to make this one an owner device too.
    pub fn ask_owner(&self) -> Result<Value, String> {
        self.owner_session(|s, remote| {
            if s.keys.owner.is_some() {
                return Err("this device has full access already".into());
            }
            let (request, code, expires) =
                drive_remote::ask_owner(s, remote, "linux").map_err(|e| e.message)?;
            Ok(json!({ "request": request.hex(), "code": code, "expiresAt": expires }))
        })
    }

    pub fn owner_status(&self, request: &str) -> Result<Value, String> {
        let request = Id::parse_hex(request).map_err(|e| e.message)?;
        self.owner_session(|s, remote| {
            let state = drive_remote::owner_status(s, remote, request).map_err(|e| e.message)?;
            Ok(json!({ "state": state }))
        })
    }

    /// Writes a new kit file with the key of a saved one and the present
    /// storage locations. The old file stays and keeps working.
    pub fn refresh_kit(
        &self,
        path: &Path,
        out: &Path,
        passphrase: Option<SecretString>,
        new_passphrase: Option<SecretString>,
    ) -> Result<Value, String> {
        let (kit, protected) = read_kit(path, passphrase.clone())?;
        self.reading(|s, remote| {
            let found = remote.locations().map_err(|e| e.message)?;
            let at: Vec<String> = found.into_iter().map(|(_, hint)| hint).collect();
            let kit = s.refresh_kit(kit, at.clone()).map_err(|e| e.message)?;
            KitPlace::take(out)?
                .write(&kit, new_passphrase.or(passphrase.filter(|_| protected)))?;
            Ok(json!({ "kit": out.display().to_string(), "locations": at }))
        })
    }

    /// Reads the history again, for changes of other devices.
    pub fn refresh(&self) -> Result<Value, String> {
        self.reading(|s, _| Ok(json!({ "head": s.head().0 })))
    }

    /// A local search over names, paths and extracted content at the verified
    /// head. The query never leaves this device.
    pub fn search(self: &Arc<Self>, query: &str, include_trash: bool) -> Result<Value, String> {
        self.reading(|_, _| Ok(()))?;
        self.index_settles(Duration::from_secs(5));
        let (hits, found, c) = {
            let mut views = self.views.lock().expect("views");
            let s = self.last()?;
            let index = views.search_index(&s);
            let (hits, found) = index.find(query, include_trash, 200);
            (hits, found, index.coverage())
        };
        Ok(json!({
            "query": query,
            "results": hits.iter().map(|h| json!({
                "path": h.path, "kind": if h.folder { "folder" } else { "file" }, "trashed": h.trashed,
                "within": h.within,
            })).collect::<Vec<_>>(),
            "total": found,
            "coverage": drive_client::view::coverage(&c),
            "index": self.indexing(),
        }))
    }

    /// The children of a folder at the verified head, from the catalog.
    /// While the service is away it is the head that was verified last. A
    /// file is a list of one.
    pub fn ls(&self, path: &str) -> Result<Value, String> {
        self.read_keys(|_| Ok(()))?;
        // It looks at the account session first, as every request does.
        let read = self.device_remote().and_then(|_| {
            let s = self.fresh();
            s.map(|s| (s, false)).or_else(|e| match self.last() {
                Ok(s) if e.kind == ErrorKind::Access => Ok((s, true)),
                _ => Err(e.message),
            })
        });
        let (s, away) = read?;
        let s = &*s;
        {
            let id = s.resolve(path).map_err(|e| e.message)?;
            let c = &s.catalog;
            let times = drive_client::view::times(s);
            let list = match &c.nodes[&id] {
                n if n.kind == NodeKind::File => vec![&**n],
                _ => c.children(id),
            };
            let entries: Vec<Value> = list
                .into_iter()
                .filter(|n| n.trashed.is_none() && !n.purged && !n.is_system())
                .map(|n| {
                    let cur = n.current_version();
                    json!({
                        "name": n.name_text(),
                        "kind": if n.kind == NodeKind::Folder { "folder" } else { "file" },
                        "versions": n.versions.iter().filter(|v| !v.purged).count(),
                        "currentRevision": cur.map(|v| v.revision),
                        "size": cur.and_then(|v| s.version_facts(v).ok()).map(|f| f.2),
                        "at": times.get(&cur.map_or(n.created_revision, |v| v.revision)).map(|t| t.0),
                    })
                })
                .collect();
            Ok(json!({ "path": path, "revision": s.head().0, "entries": entries, "away": away }))
        }
    }

    /// The versions of a file, or a change that makes an earlier one current
    /// again, for a client that knows a path and a revision.
    pub fn versions(&self, path: &str) -> Result<Value, String> {
        let id = {
            let s = self.finding(path)?;
            let id = s.resolve(path).map_err(|e| e.message)?;
            if s.catalog.nodes[&id].kind == NodeKind::Folder {
                return Err(format!("{path} is a folder; only files have versions"));
            }
            id
        };
        self.view("versions", &json!({ "id": id.hex() }))
    }

    pub fn restore_version(&self, path: &str, revision: u64) -> Result<Value, String> {
        let request = {
            let s = self.finding(path)?;
            let node = item(&s, &json!({ "path": path }))?;
            let v = version_of(node, &json!(revision))?;
            json!({ "id": node.id.hex(), "version": v.version_id.hex() })
        };
        self.view("restoreItemVersion", &request)
    }

    /// On an owner device: writes a snapshot of the head and a head
    /// checkpoint to every recovery root.
    pub fn snapshot(&self) -> Result<Value, String> {
        self.reading(|s, remote| {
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

    /// Sends the keys of the vault to every current device again.
    pub fn send_keys(&self) -> Result<Value, String> {
        self.owner_session(|s, _| {
            let n = s.send_keys().map_err(|e| e.message)?;
            Ok(json!({ "sent": n }))
        })
    }

    /// The jobs that go on and the last ones that ended: at most `ended`,
    /// with a smaller number than `before` for a look further back. With the
    /// `change` of an earlier answer as `since`, an answer without news is
    /// short.
    pub fn jobs(&self, req: &Value) -> Result<Value, String> {
        let ended = req["ended"].as_u64().unwrap_or(200).min(2000) as usize;
        let before = req["before"].as_i64();
        let speeds = self.speeds();
        let locked = self.is_locked();
        let (list, change) = {
            let j = self.journal.lock().expect("journal");
            // Names come and go with the keys.
            let change = format!("{}-{}", j.changes(), u8::from(locked));
            if speeds.is_empty() && req["since"] == change.as_str() {
                return Ok(json!({ "change": change, "unchanged": true }));
            }
            (j.jobs(ended, before)?, change)
        };
        let jobs: Vec<Value> = list.iter().map(|j| self.show(j, &speeds)).collect();
        Ok(json!({ "jobs": jobs, "change": change }))
    }

    pub fn job(&self, id: i64) -> Result<Value, String> {
        let job = self.find_job(id)?;
        Ok(self.show(&job, &self.speeds()))
    }

    pub(crate) fn find_job(&self, id: i64) -> Result<Job, String> {
        let job = self.journal.lock().expect("journal").job(id)?;
        job.ok_or_else(|| format!("no job {id}"))
    }

    fn speeds(&self) -> HashMap<i64, u64> {
        let running = self.running.lock().expect("running");
        running.iter().map(|(id, m)| (*id, m.speed())).collect()
    }

    fn show(&self, job: &Job, speeds: &HashMap<i64, u64>) -> Value {
        let meta = self.meta(job).ok();
        let file = meta
            .as_ref()
            .filter(|_| job.direction == "download")
            .map(|m| Path::new(&m.dest).join(&m.name).display().to_string());
        json!({
            "job": job.id,
            "direction": job.direction,
            "state": job.state,
            "reason": match &meta {
                Some(m) => m.unveil(&job.reason),
                None => crate::journal::kind_of(&job.reason).into(),
            },
            "name": meta.as_ref().map(|m| &m.name),
            "dest": meta.as_ref().map(|m| &m.dest),
            // Where a download is, once it is complete.
            "file": file,
            "source": meta.as_ref().filter(|m| job.direction == "upload" && m.origin.is_none()).map(|m| &m.source),
            // The file of the vault that the job is about.
            "vaultPath": meta.as_ref().map(|m| match job.direction.as_str() {
                "download" => vault_path(&m.source),
                _ => vault_path(&format!("{}/{}", m.dest, m.beside.as_ref().unwrap_or(&m.name))),
            }),
            // The name that it got instead, because another device changed
            // the file meanwhile.
            "conflict": meta.as_ref().filter(|_| job.state == "complete").and_then(|m| m.beside.as_ref()),
            "version": job.version_id.map(|v| v.hex()),
            // Its record is made and may be in the vault soon, also while it
            // waits for the network in between.
            "publishing": job.direction == "upload" && (job.state == "publishing"
                || job.manifest_digest.is_some()
                    && !matches!(job.state.as_str(), "complete" | "canceled" | "failed")),
            "size": job.size,
            "confirmedBytes": job.done,
            "bytesPerSecond": speeds.get(&job.id),
            "priority": job.priority,
            "segmentsSent": job.segments_sent,
            "revision": job.revision,
            // A damaged copy that was found and passed over, or waits.
            "incident": Some(&job.incident).filter(|i| !i.is_empty()),
            // The service ends the session of an upload that rests: from then
            // on it starts from the beginning.
            "expiresAt": (job.state == "paused" && job.direction == "upload"
                && job.session_id.is_some()).then(|| job.active_at + UPLOAD_GRACE),
            "resolutions": resolutions(job),
        })
    }

    /// Takes ended jobs off the list: one, or all.
    pub fn forget_jobs(&self, id: Option<i64>) -> Result<Value, String> {
        self.remove_leftovers();
        let which = id.map_or(Forget::All, Forget::One);
        let n = self.journal.lock().expect("journal").forget(which)?;
        if let Some(id) = id.filter(|_| n == 0) {
            let state = self.find_job(id)?.state;
            return Err(format!("job {id} is {state} and stays in the list"));
        }
        self.metas.lock().expect("metas").clear();
        Ok(json!({ "forgotten": n }))
    }

    /// Removes the decrypted bytes that a canceled or failed download left
    /// in its folder. While the device is locked nobody knows where they
    /// are; the next unlock removes them.
    fn remove_leftovers(&self) {
        let list = self.journal.lock().expect("journal").leftovers();
        for id in list.unwrap_or_default() {
            if let Ok(job) = self.find_job(id) {
                self.remove_partial(&job);
            }
        }
    }

    fn remove_partial(&self, job: &Job) {
        let Ok(meta) = self.meta(job) else { return };
        if let Some(old) = &meta.moved_from {
            let _ = fs::remove_file(old);
        }
        match fs::remove_file(Self::partial_path(&meta, job)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                eprintln!("the partial file of job {}: {e}", job.id);
            }
            _ => {
                let mut j = self.journal.lock().expect("journal");
                let _ = j.set_partial(job.id, false);
            }
        }
    }

    /// What a job that ended without its file leaves behind.
    fn clean_after(&self, id: i64) {
        let Ok(job) = self.find_job(id) else { return };
        if !matches!(job.state.as_str(), "canceled" | "failed") {
            return;
        }
        if job.direction == "download" {
            self.remove_partial(&job);
        } else if let Err(e) = self.forget_version_key(&job) {
            eprintln!("the key of job {id}: {e}");
        }
    }

    pub fn pause(&self, id: Option<i64>) -> Result<Value, String> {
        let mut j = self.journal.lock().expect("journal");
        let from = [
            "queued",
            "preparing",
            "transferring",
            "reconciling",
            "waitingForNetwork",
            "locked",
        ];
        let mut n = 0;
        for job in j.in_states(&from)? {
            if id.is_none_or(|i| i == job)
                && j.transition(job, &from, "paused", "paused by the user")?
            {
                self.stop_job(job);
                n += 1;
            }
        }
        Ok(json!({ "paused": n }))
    }

    pub fn resume(&self, id: Option<i64>) -> Result<Value, String> {
        let mut j = self.journal.lock().expect("journal");
        let mut n = 0;
        let from = ["paused", "blocked", "waitingForNetwork"];
        for job in j.in_states(&from)? {
            if id.is_none_or(|i| i == job) && j.transition(job, &from, "reconciling", "")? {
                self.retry.lock().expect("retry").remove(&job);
                n += 1;
            }
        }
        drop(j);
        self.wake();
        Ok(json!({ "resumed": n }))
    }

    /// Cancel fences the upload session; it never changes an existing file.
    /// When the commit of an upload may have been sent, the history decides:
    /// a version that exists is never reported as canceled.
    pub fn cancel(&self, id: i64) -> Result<Value, String> {
        let job = self.find_job(id)?;
        if TERMINAL.contains(&job.state.as_str()) {
            return Err(format!("job {id} is {}", job.state));
        }
        let upload = job.direction == "upload";
        let mut fenced = false;
        if job.commit_sent && (upload || job.state == "publishing") {
            if job.state == "publishing" {
                return Err(if upload {
                    "the signature of this version is sent; it publishes and can then go to trash"
                } else {
                    "the file is complete and gets its name now"
                }
                .into());
            }
            self.prove_unpublished(&job)?;
            fenced = true;
        }
        let from = [
            "queued",
            "preparing",
            "transferring",
            "reconciling",
            "waitingForNetwork",
            "publishing",
            "paused",
            "blocked",
            "locked",
        ];
        {
            let mut j = self.journal.lock().expect("journal");
            // The commit may have been sent since.
            let now = j.job(id)?.ok_or_else(|| format!("no job {id}"))?;
            let committing = now.state == "publishing" && now.commit_sent;
            if committing || !j.transition(id, &from, "canceled", "canceled by the user")? {
                return Err(format!("job {id} cannot be canceled now"));
            }
            self.stop_job(id);
            if let (Some(session), false) = (job.session_id, fenced) {
                j.add_fence(session, job.operation_id)?;
            }
        }
        // The service hears of it beside this answer, or when it is back.
        *self.fence_at.lock().expect("fences") = (0, Instant::now());
        self.wake();
        // A running job cleans up when it ends; this is for all others.
        self.clean_after(id);
        Ok(json!({ "canceled": id }))
    }

    /// An error unless the history shows that the version of this upload
    /// does not exist, and its session can publish nothing any more.
    fn prove_unpublished(&self, job: &Job) -> Result<(), String> {
        let unpublished = || {
            let s = self.fresh().map_err(|e| {
                format!(
                    "whether this version was published is not known yet: {}",
                    e.message
                )
            })?;
            match job.manifest_digest.and_then(|d| committed_at(&s, &d)) {
                Some(_) => Err("this version is published; it can go to trash".to_string()),
                None => Ok(()),
            }
        };
        unpublished()?;
        if let Some(session) = job.session_id {
            self.device_remote()?
                .cancel_upload(session, job.operation_id)
                .map_err(|e| e.message)?;
        }
        unpublished()
    }

    pub(crate) fn bell(&self) -> Arc<crate::events::Bell> {
        self.bell.clone()
    }

    pub fn status(self: &Arc<Self>) -> Result<Value, String> {
        let settings = self.settings().ok();
        let locked = self.keys.lock().expect("keys").is_none();
        let independent = self.independent_status();
        let removed = self.paths.removed().exists();
        let session = self.last().ok();
        let head = session.as_ref().map(|s| s.head().0);
        let online = session.is_some() && !self.away.load(Ordering::SeqCst);
        let owner = session.as_ref().is_some_and(|s| s.keys.owner.is_some());
        let recovery = session
            .as_ref()
            .map(|s| drive_client::view::status_text(s.state.status));
        let warning = self.warning.lock().expect("warning").clone();
        let (update, warning) = match warning {
            Some(w) if w.contains(crate::held::UPDATE) => (Some(w), None),
            w => (None, w),
        };
        let warning = warning.or_else(|| session.as_ref().and_then(|s| s.unchecked()));
        let counts = self.journal.lock().expect("journal").counts()?;
        let counts: HashMap<String, u64> = counts.into_iter().collect();
        Ok(json!({
            "protocol": crate::ipc::IPC_VERSION,
            "vault": settings.as_ref().map(|s| s.vault.clone()),
            "service": settings.map(|s| s.service),
            "locked": locked,
            "online": online,
            "head": head,
            "jobs": counts,
            "independent": independent,
            "account": self.account(),
            "owner": owner,
            "recovery": recovery,
            // The kit can still be written again.
            "kitKept": self.keys.lock().expect("keys").as_ref().is_some_and(|k| k.contents.kit.is_some()),
            // The service gives this device nothing any more.
            "denied": removed || self.denied.load(Ordering::SeqCst),
            // An owner device removed this one, as the signed history says.
            "removed": removed,
            "sessionRefused": self.refused.lock().expect("refused").is_some(),
            "kept": crate::kept::list(&self.paths),
            "keyring": self.keyring_status(),
            "shared": self.shares_status(),
            "moves": self.moves_status(),
            // The shared folders open together; they can be here without a
            // vault of the person.
            "sharedProblem": self.shares_problem(),
            "sharedLocked": self.has_ring() && !self.ring_open(),
            "screenLock": self.screen_status(),
            // The state of an import from an old vault, if there was one.
            "import": self.import_state(),
            // And of a restore into a folder.
            "restore": self.restore_state(),
            // The vault as a folder, and what was written there and waits.
            "mount": self.mount_state(),
            "syncs": self.sync_states(false).unwrap_or_default(),
            // The recovery drill that runs, and the last one.
            "drill": self.drill_status(),
            "limits": self.line.limits(),
            "mostWorkers": MAX_WORKERS,
            // Not while a call asks the service about it.
            "pairingCode": self.pairing.try_lock().ok().and_then(|p| Some(p.as_ref()?.code.clone())),
            "pairingExpiresAt": self.pairing.try_lock().ok().and_then(|p| Some(p.as_ref()?.expires_at)),
            "securityWarning": warning,
            // The vault is as it should be, but this program is too old.
            "updateNeeded": update,
            "reviewed": false,
            "notice": "the protocol has not been externally reviewed; keep another copy of irreplaceable files",
        }))
    }

    fn forget_version_key(&self, job: &Job) -> Result<(), String> {
        let mut keys = self.keys.lock().expect("keys");
        if let Some(k) = keys.as_mut() {
            let of = job.operation_id.hex();
            if k.contents.version_keys.remove(&of).is_some() {
                k.save(&self.paths.keystore())?;
            }
        }
        Ok(())
    }

    // -- Scheduler -------------------------------------------------------------

    /// Runs jobs until the process ends.
    pub fn run_scheduler(self: &Arc<Self>) {
        let mut trimmed = Instant::now();
        loop {
            if trimmed.elapsed() > Duration::from_secs(5)
                && self.freed.swap(false, Ordering::SeqCst)
            {
                give_back_memory();
                trimmed = Instant::now();
            }
            if self.ended.load(Ordering::SeqCst) {
                return;
            }
            // A long transfer outlives an account session. After a night of
            // sleep a new one comes before the first request.
            self.renew_in_time();
            self.try_new_token();
            self.shares_due();
            let busy = self.schedule();
            self.announce();
            self.batches_due();
            self.import_due();
            self.files_due();
            self.restore_due();
            self.previews_due();
            self.fetches_due();
            self.worker_due();
            if !busy {
                self.look_for_work();
                self.access_due();
                self.cleanup_due();
                self.remake_due();
            }
            crate::hooks::done("turn");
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
        self.send_fences();
        let gone = || !self.has_session() || self.away.load(Ordering::SeqCst);
        if self.look.swap(false, Ordering::SeqCst) || gone() {
            let _ = self.fresh();
            if gone() {
                self.down.store(true, Ordering::SeqCst);
                self.wait_for_service();
                return busy();
            }
        }
        if self.down.swap(false, Ordering::SeqCst) {
            // The service is back: nobody waits for the rest of a pause.
            self.retry.lock().expect("retry").clear();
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
                            crate::hooks::done("job");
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

    /// Says of every job that cannot start now what it waits for.
    fn wait_for_service(&self) {
        // Never both locks at once: cancel takes them the other way round.
        let running: Vec<i64> = {
            let running = self.running.lock().expect("running");
            running.keys().copied().collect()
        };
        let mut j = self.journal.lock().expect("journal");
        let from = ["preparing", "transferring", "reconciling", "publishing"];
        for id in j.in_states(&from).unwrap_or_default() {
            if !running.contains(&id) {
                let _ = j.transition(
                    id,
                    &from,
                    "waitingForNetwork",
                    "the service is not reachable",
                );
            }
        }
    }

    /// Tells the service of canceled uploads, so that it gives their space
    /// back. It is tried until the service confirms or knows no such session.
    fn send_fences(&self) {
        if self.fence_at.lock().expect("fences").1 > Instant::now() {
            return;
        }
        let list = self.journal.lock().expect("journal").fences();
        for (session, operation) in list.unwrap_or_default() {
            let Ok(remote) = self.device_remote() else {
                return;
            };
            match remote.cancel_upload(session, operation) {
                Err(e) if e.kind == ErrorKind::Access || unauthorized(&e) => {
                    let mut at = self.fence_at.lock().expect("fences");
                    let wait = Self::backoff().delay(at.0 + 2, None);
                    *at = (at.0 + 1, Instant::now() + wait);
                    return;
                }
                _ => {
                    let mut j = self.journal.lock().expect("journal");
                    let _ = j.end_fence(session);
                }
            }
        }
    }

    /// Lets waiting jobs go on once there is another account session than
    /// the one that the service refused.
    fn try_new_token(&self) {
        let mut refused = self.refused.lock().expect("refused");
        let Some(old) = refused.as_ref() else { return };
        let now = self.settings().and_then(|s| Self::read_token(&s));
        if now.is_ok_and(|t| t != *old) {
            *refused = None;
            drop(refused);
            self.use_token();
            self.retry.lock().expect("retry").clear();
        }
    }

    fn run_job(self: &Arc<Self>, id: i64, meter: &Arc<JobMeter>) {
        self.run_to_stop(id, meter);
        self.note_end(id);
        self.clean_after(id);
    }

    fn run_to_stop(self: &Arc<Self>, id: i64, meter: &Arc<JobMeter>) {
        let job = match self.journal.lock().expect("journal").job(id) {
            Ok(Some(j)) => j,
            _ => return,
        };
        let result = if job.direction == "download" {
            self.run_download(&job, meter)
        } else {
            self.run_upload(&job, meter)
        };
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
        drop(j);
        let mut renewed = false;
        let (to, why) = match stop {
            Stop::Interrupted => return,
            Stop::SignedOut => {
                renewed = self.renew_refused();
                let why = if renewed {
                    "a new account session"
                } else {
                    "the account session ended; sign in again"
                };
                ("waitingForNetwork", why.into())
            }
            Stop::Network(m) => ("waitingForNetwork", m),
            Stop::Blocked(m) => ("blocked", m),
            Stop::Failed(m) => ("failed", m),
        };
        let why = match self.meta(&job) {
            Ok(m) => m.veil(&why),
            // Locked meanwhile: nobody can tell which words are names.
            Err(_) => crate::journal::kind(&why).into(),
        };
        let _ = self.journal.lock().expect("journal").transition(
            id,
            crate::journal::RESUMABLE,
            to,
            &why,
        );
        if matches!(to, "blocked" | "failed") {
            self.drop_early(id);
        }
        if to == "waitingForNetwork" {
            let mut retry = self.retry.lock().expect("retry");
            let tries = retry.get(&id).map_or(0, |(n, _)| *n);
            let mut at = Instant::now();
            if !renewed || tries > 0 {
                at += Self::backoff().delay(tries, None);
            }
            retry.insert(id, (tries + 1, at));
            drop(retry);
            // One object that cannot be read is no reason to go offline.
            self.look.store(true, Ordering::SeqCst);
        } else if why.contains("grantDenied") {
            // The history says whether this device was removed.
            self.look.store(true, Ordering::SeqCst);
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

    pub(crate) fn meta(&self, job: &Job) -> Result<Arc<Meta>, Stop> {
        // In this order a lock that comes now still drops what this keeps.
        let mut metas = self.metas.lock().expect("metas");
        if self.is_locked() {
            return Err(Stop::Interrupted);
        }
        if let Some(m) = metas.get(&job.id) {
            return Ok(m.clone());
        }
        let key = self
            .read_keys(|k| k.journal_key())
            .map_err(|_| Stop::Interrupted)?;
        let meta = Arc::new(Journal::unseal::<Meta>(&key, &job.meta).map_err(Stop::Failed)?);
        metas.insert(job.id, meta.clone());
        Ok(meta)
    }

    /// The session that was verified last, for a job.
    fn opened(&self) -> Result<Arc<Session>, Stop> {
        self.last().map_err(|e| {
            if self.is_locked() {
                Stop::Interrupted
            } else {
                Stop::Network(e)
            }
        })
    }

    fn changed(why: &str) -> Stop {
        Stop::Blocked(format!("source changed: {why}; restart as a new version"))
    }

    pub(crate) fn check_source(meta: &Meta) -> Result<(), Stop> {
        match Fingerprint::of(Path::new(&meta.source)) {
            Ok(f) if meta.fingerprint.is_still(&f, Path::new(&meta.source)) => Ok(()),
            Ok(_) => Err(Self::changed("its size, times or identity differ")),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(Stop::Blocked(
                format!("denied permission: {}: {e}", meta.source),
            )),
            Err(e) => Err(Self::changed(&format!("it cannot be read: {e}"))),
        }
    }

    // -- Upload ------------------------------------------------------------------

    fn run_upload(self: &Arc<Self>, job: &Job, meter: &Arc<JobMeter>) -> Result<(), Stop> {
        let meta = self.meta(job)?;
        let mut job = job.clone();
        if job.state == "queued" {
            self.set(job.id, &["queued"], "preparing")?;
            job.state = "preparing".into();
        }
        if matches!(job.state.as_str(), "reconciling" | "waitingForNetwork")
            && job.manifest_digest.is_some()
        {
            // A commit may have been sent: its outcome comes first.
            self.set(job.id, &[job.state.as_str()], "publishing")?;
            job.state = "publishing".into();
        }
        if matches!(
            job.state.as_str(),
            "preparing" | "reconciling" | "waitingForNetwork"
        ) {
            Self::check_source(&meta)?;
            let key = self.version_key(&job)?;
            let _ = key;
            let remote = self.metered_remote(meter.clone()).map_err(Stop::Network)?;
            let (vault, bounds, lens, wanted) = {
                let s = self.opened()?;
                let lens = plain_lengths(job.size, s.segment_bytes as u64);
                // The storage that the folder names. A folder that is gone
                // has its own answer at the commit.
                let folder = match &meta.folder {
                    Some(id) => Id::parse_hex(id).ok(),
                    None => s.resolve(&meta.dest).ok(),
                };
                let wanted = folder.map(|f| drive_client::placement::of(&s, f).0);
                (
                    s.state.vault(),
                    s.segment_bounds(job.size),
                    lens,
                    wanted.unwrap_or_default(),
                )
            };
            let info = remote.start_upload_at(vault, job.operation_id, &bounds, &wanted)?;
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
            self.publish(&job, &meta, meter)?;
        }
        Ok(())
    }

    /// Sends every segment without a receipt, from several workers.
    fn transfer(
        self: &Arc<Self>,
        job: &Job,
        meta: &Arc<Meta>,
        meter: &Arc<JobMeter>,
    ) -> Result<(), Stop> {
        let session_id = job
            .session_id
            .ok_or(Stop::Failed("no upload session".into()))?;
        let key = self.version_key(job)?;
        let remote = Arc::new(self.metered_remote(meter.clone()).map_err(Stop::Network)?);
        let segment_bytes = self.opened()?.segment_bytes as u64;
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
        let file = Source::open(meta).map_err(|e| Self::changed(&e.to_string()))?;
        let errors: Mutex<Vec<Stop>> = Mutex::new(Vec::new());
        let early = self.preview_early(job, meta);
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
        early.end(!errors.is_empty());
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
        file: &Source,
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
    fn publish(
        self: &Arc<Self>,
        job: &Job,
        meta: &Meta,
        meter: &Arc<JobMeter>,
    ) -> Result<(), Stop> {
        // Nothing is signed for a folder that is gone or a name that is
        // taken; the job can still be canceled then.
        let s = self.fresh()?;
        if let Some(rev) = job.manifest_digest.and_then(|d| committed_at(&s, &d)) {
            // It counts as saved when it is in the recovery storage.
            if !self
                .device_remote()
                .map_err(Stop::Network)?
                .is_saved(s.state.vault(), rev)?
            {
                return Err(Stop::Network(SAVING.into()));
            }
            return self.finish_upload(job, rev, meta, &job.manifest_digest.expect("checked"));
        }
        placed(&s, meta)?;
        drop(s);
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
        let window = {
            let s = self.opened()?;
            (s.window_bytes, s.segment_bytes as u64)
        };
        let file = Source::open(meta).map_err(|e| Self::changed(&e.to_string()))?;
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
        let remote = self.metered_remote(meter.clone()).map_err(Stop::Network)?;
        // A version of today belongs to the keys of today.
        let s = self.fresh().map_err(|e| match self.is_locked() {
            true => Stop::Interrupted,
            false => e.into(),
        })?;
        let (mut bytes, mut digest) = s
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
        let mut keys = s.key_mark();
        drop(s);
        let mut attempt = 0;
        loop {
            // The digest of the manifest shows later whether it was committed.
            self.journal
                .lock()
                .expect("journal")
                .set_manifest(job.id, &digest)
                .map_err(Stop::Failed)?;
            remote.put_manifest(session_id, &bytes)?;
            self.faults.point("after-manifest");
            let staged = StagedVersion {
                version_id: version,
                manifest_digest: digest,
                keys,
            };
            match self.changing(|s| self.commit_version(s, job, meta, &staged)) {
                // The keys changed after the manifest was made. The segments
                // are stored; only the manifest is made again.
                Err(Stop::Failed(m)) if m.contains("staleKeys") && attempt < 3 => {
                    attempt += 1;
                    let s = self.fresh()?;
                    (bytes, digest) = s.rewrap(&bytes, &key)?;
                    keys = s.key_mark();
                }
                done => return self.finish_upload(job, done?, meta, &digest),
            }
        }
    }

    /// Keeps the name that an upload gets beside a file that another device
    /// changed, before anything is published: the outcome of the commit can
    /// be known only after a restart.
    fn note_beside(&self, job: &Job, beside: &Option<String>) -> Result<(), Stop> {
        let old = self.meta(job)?;
        if old.beside == *beside {
            return Ok(());
        }
        let mut meta = Meta::clone(&old);
        meta.beside = beside.clone();
        self.keep_meta(job, &meta)
    }

    fn keep_meta(&self, job: &Job, meta: &Meta) -> Result<(), Stop> {
        let key = self
            .read_keys(|k| k.journal_key())
            .map_err(|_| Stop::Interrupted)?;
        let sealed = Journal::seal(&key, meta);
        let mut metas = self.metas.lock().expect("metas");
        self.journal
            .lock()
            .expect("journal")
            .set_meta(job.id, &sealed)
            .map_err(Stop::Failed)?;
        // The next look reads it again; after a lock nothing stays here.
        metas.remove(&job.id);
        Ok(())
    }

    fn commit_version(
        &self,
        s: &mut Session,
        job: &Job,
        meta: &Meta,
        staged: &StagedVersion,
    ) -> Result<u64, Stop> {
        let mut attempt = 0;
        loop {
            let (parent, existing) = placed(s, meta)?;
            let beside = existing.zip(meta.started).and_then(|(id, started)| {
                let have = drive_client::view::siblings(s, parent);
                s.conflict_name(id, started, &have.into_iter().map(|x| x.0).collect())
            });
            self.note_beside(job, &beside)?;
            let mut op = match existing {
                Some(id) if beside.is_none() => Operation::new(OpKind::AddVersion, id),
                _ => {
                    let mut op = Operation::new(OpKind::CreateFile, Id::random());
                    op.parent_id = Some(parent);
                    let name = beside.unwrap_or_else(|| meta.name.clone());
                    op.name = Some(name.into_bytes());
                    op.mtime_ns = Some(meta.fingerprint.mtime_ns);
                    op
                }
            };
            op.version_id = Some(staged.version_id);
            op.manifest_digest = Some(staged.manifest_digest);
            // From here on only the history says whether it was published.
            let mine = self.journal.lock().expect("journal").commit_now(job.id);
            if !mine.map_err(Stop::Failed)? {
                return Err(Stop::Interrupted);
            }
            self.faults.point("before-commit");
            match s.commit(vec![op], std::slice::from_ref(staged)) {
                Ok(rev) => {
                    self.faults.point("after-commit");
                    return Ok(rev);
                }
                // Another writer moved the head: read it again and retry.
                Err(e) if e.message.contains("staleHead") && attempt < 3 => {
                    attempt += 1;
                    s.reload()?;
                }
                Err(e) if drive_client::store::is_pending(&e) => {
                    return Err(Stop::Network(SAVING.into()))
                }
                Err(e) => {
                    // The outcome may be unknown: the manifest decides.
                    if s.reload().is_ok() {
                        if let Some(rev) = committed_at(s, &staged.manifest_digest) {
                            return Ok(rev);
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
        let meta = self.meta(job)?;
        if !one_name(&meta.name) {
            return Err(Stop::Failed(
                "the name of this file would put it outside the folder".into(),
            ));
        }
        let digest = job
            .manifest_digest
            .ok_or(Stop::Failed("no pinned version".into()))?;
        let (secret, (key, manifest)) = {
            let s = self.opened()?;
            version_secret(&s, &digest, meta.revision).map_err(Stop::Failed)?
        };
        let partial = Self::partial_path(&meta, job);
        let done = self.download_to(job, &meta, &partial, (&key, &manifest, &secret), meter);
        // The device was removed meanwhile, and nothing else knows the file.
        if done.is_err() && matches!(self.journal().job(job.id), Ok(None)) {
            let _ = fs::remove_file(&partial);
        }
        done
    }

    fn download_to(
        self: &Arc<Self>,
        job: &Job,
        meta: &Meta,
        partial: &Path,
        (key, manifest, secret): (
            &Identity,
            &drive_archive::model::Manifest,
            &drive_archive::model::ManifestSecret,
        ),
        meter: &Arc<JobMeter>,
    ) -> Result<(), Stop> {
        let final_path = Path::new(&meta.dest).join(&meta.name);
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
                return self.adopt_final(job, meta, &final_path, secret);
            }
            let taken;
            let meta = match &meta.moved_from {
                Some(old) => {
                    taken = self.take_over(job, meta, partial, Path::new(old), secret)?;
                    &taken
                }
                None => meta,
            };
            let have = fs::metadata(partial).map(|m| m.len()).unwrap_or(0);
            let need = secret.size.saturating_sub(have.min(secret.size));
            if free_bytes(Path::new(&meta.dest)).is_some_and(|f| f < need) {
                return Err(Stop::Blocked(format!(
                    "full disk: {} more are needed in {}; free space or choose another folder",
                    crate::text::size(need),
                    meta.dest
                )));
            }
            self.set(job.id, &["preparing"], "transferring")?;
            state = "transferring".into();
        }
        if state == "transferring" {
            self.fetch_all(job, meta, partial, key, manifest, secret, meter)?;
            self.set(job.id, &["transferring"], "publishing")?;
            state = "publishing".into();
        }
        if state == "publishing" {
            return self.place(job, meta, partial, &final_path, secret);
        }
        Ok(())
    }

    /// Copies the good ranges of the file that the job began on another file
    /// system, checks each, and then drops that file. A range that does not
    /// verify is fetched again.
    fn take_over(
        &self,
        job: &Job,
        meta: &Meta,
        partial: &Path,
        old: &Path,
        secret: &drive_archive::model::ManifestSecret,
    ) -> Result<Meta, Stop> {
        let from = fs::File::open(old).ok();
        let full = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::StorageFull => {
                Stop::Blocked(format!("full disk: {}: {e}", meta.dest))
            }
            _ => Stop::Blocked(format!("denied permission: {}: {e}", meta.dest)),
        };
        let to = open_partial(partial)?;
        let segments = {
            let j = self.journal.lock().expect("journal");
            j.segments(job.id).map_err(Stop::Failed)?
        };
        let offsets = offsets(secret);
        for seg in segments.iter().filter(|s| s.confirmed) {
            self.still(job.id, "preparing")?;
            let at = offsets[seg.idx as usize];
            let mut plain = vec![0u8; seg.plain_len as usize];
            let read = from
                .as_ref()
                .is_some_and(|f| f.read_all_at(&mut plain, at).is_ok());
            let digest = secret.segments[seg.idx as usize].plaintext_digest;
            if read && drive_archive::Digest::of(&plain) == digest {
                to.write_full_at(&plain, at).map_err(full)?;
            } else {
                let mut j = self.journal.lock().expect("journal");
                j.not_durable(job.id, seg.idx).map_err(Stop::Failed)?;
            }
        }
        to.sync_all().map_err(full)?;
        let taken = Meta {
            moved_from: None,
            origin: None,
            ..meta.clone()
        };
        self.keep_meta(job, &taken)?;
        let _ = fs::remove_file(old);
        Ok(taken)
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
            return self.finish_download(job, meta);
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
        self.journal
            .lock()
            .expect("journal")
            .set_partial(job.id, true)
            .map_err(Stop::Failed)?;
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
                        let plain = self.verified(job, &source, &object, seg.idx, |bytes| {
                            drive_archive::archive::Archive::open_segment(
                                bytes,
                                reference,
                                &secret.segments[i],
                                key,
                            )
                        })?;
                        file.write_full_at(&plain, offsets[i])
                            .and_then(|_| file.sync_data())
                            .map_err(|e| {
                                if e.kind() == std::io::ErrorKind::StorageFull {
                                    Stop::Blocked(format!("full disk: {}: {e}", meta.dest))
                                } else {
                                    Stop::Blocked(format!("denied permission: {e}"))
                                }
                            })?;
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
    /// job keeps which replica was damaged. A replica that cannot be asked
    /// neither hides the damage nor ends the job: it may hold the good copy.
    fn verified<T>(
        &self,
        job: &Job,
        source: &RemoteSource,
        object: &str,
        segment: u64,
        open: impl Fn(&[u8]) -> drive_client::Result<T>,
    ) -> Result<T, Stop> {
        let limit = drive_archive::crypto::MAX_SEGMENT_CIPHERTEXT + 1024;
        let incident = |what: &str| {
            let mut j = self.journal.lock().expect("journal");
            j.add_incident(job.id, what).map_err(Stop::Failed)
        };
        let mut replica = 0;
        let mut damaged: Vec<String> = Vec::new();
        let mut away: Option<String> = None;
        loop {
            // The service itself passes over a copy that is missing or cut.
            let asked = match damaged.is_empty() {
                true => drive_archive::source::Source::get(source, object, limit),
                false => source.get_replica(object, limit, replica),
            };
            let read = match asked {
                // The first source may give good bytes the next time.
                Err(e) if replica > 0 && e.kind == ErrorKind::Access => {
                    incident(&format!(
                        "segment {segment} did not verify from {}",
                        damaged.last().map_or("", String::as_str)
                    ))?;
                    away = Some(format!("replica {replica} is out of reach: {}", e.message));
                    None
                }
                Err(e) if !damaged.is_empty() => {
                    incident(&format!(
                        "segment {segment} did not verify from {}",
                        damaged.join(", ")
                    ))?;
                    return Err(e.into());
                }
                r => r?,
            };
            let Some(bytes) = read else {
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
                    incident(&format!(
                        "segment {segment} did not verify from {}; replica {replica} gave it",
                        damaged.join(", ")
                    ))?;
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
        // Every byte came from storage and fits: that is a check as well.
        if let Some(v) = job.version_id {
            let mut j = self.journal.lock().expect("journal");
            j.checked(v, None).map_err(Stop::Failed)?;
        }
        // The file is as old as its source. A file system that cannot keep
        // the time still gets the file.
        let _ = fs::File::options()
            .write(true)
            .open(partial)
            .and_then(|f| f.set_modified(time_of(secret.mtime_ns)));
        let mine = self.journal.lock().expect("journal").commit_now(job.id);
        if !mine.map_err(Stop::Failed)? {
            return Err(Stop::Interrupted);
        }
        self.faults.point("before-rename");
        if let Err(e) = put_in_place(partial, final_path) {
            // A crash can leave the file under both names.
            let same = e.kind() == std::io::ErrorKind::AlreadyExists
                && check_file(final_path, secret)
                    .is_ok_and(|(size, d, _)| size == secret.size && d == secret.file_digest);
            if same {
                fs::remove_file(partial)
                    .map_err(|e| Stop::Blocked(format!("denied permission: {e}")))?;
                return self.finish_download(job, meta);
            }
            return Err(Stop::Blocked(
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    format!(
                        "name collision: {} exists; it is never overwritten",
                        final_path.display()
                    )
                } else {
                    format!("denied permission: {e}")
                },
            ));
        }
        if let Some(dir) = final_path.parent() {
            drive_system::private::sync_dir(dir)
                .map_err(|e| Stop::Blocked(format!("denied permission: {e}")))?;
        }
        self.faults.point("after-rename");
        self.finish_download(job, meta)
    }

    fn finish_download(&self, job: &Job, meta: &Meta) -> Result<(), Stop> {
        // The lock holds the name maps of two downloads apart.
        let mut j = self.journal.lock().expect("journal");
        if let Some((original, reason)) = &meta.mapped {
            // The file is there and good: a map that cannot be written is no
            // reason to fetch it again.
            if let Err(e) = map_name(meta, original, reason) {
                j.add_incident(job.id, &format!("the name map was not written: {e}"))
                    .map_err(Stop::Failed)?;
            }
        }
        if let Some(old) = &meta.moved_from {
            let _ = fs::remove_file(old);
        }
        j.set_partial(job.id, false).map_err(Stop::Failed)?;
        j.complete(job.id, 0).map_err(Stop::Failed)
    }

    /// Completes an upload. Its previews are due from then on and never hold
    /// it up; the journal knows their file, see `previews_due`.
    fn finish_upload(
        &self,
        job: &Job,
        revision: u64,
        _: &Meta,
        _: &drive_archive::Digest,
    ) -> Result<(), Stop> {
        self.finish(job, revision)?;
        self.faults.point("before-previews");
        Ok(())
    }

    fn finish(&self, job: &Job, revision: u64) -> Result<(), Stop> {
        self.journal
            .lock()
            .expect("journal")
            .complete(job.id, revision)
            .map_err(Stop::Failed)?;
        self.forget_version_key(job).map_err(Stop::Failed)
    }
}

/// What the person can choose for a job that waits, beside trying again:
/// what `redirect` takes, or `restart`.
fn resolutions(job: &Job) -> &'static [&'static str] {
    if job.state != "blocked" {
        return &[];
    }
    match (job.direction.as_str(), crate::journal::kind_of(&job.reason)) {
        ("download", "full disk" | "denied permission") => &["to"],
        ("download", "name collision") => &["to", "name"],
        ("upload", "missing destination") => &["to"],
        ("upload", "name collision") => &["newVersion", "keepBoth", "name", "to"],
        ("upload", "source changed") => &["restart"],
        _ => &[],
    }
}

/// The files that make this computer a device of the vault. The settings
/// name the vault of the removal, so they go last.
fn erase_files(paths: &Paths) -> Result<(), String> {
    let mut first = Ok(());
    let keyring = crate::keyring::forget(&paths.keyring());
    for file in [
        paths.keystore(),
        paths.vault_cache(),
        paths.keyring(),
        paths.old_vault("import"),
        paths.held(),
        paths.settings(),
    ] {
        if let Err(e) = fs::remove_file(&file) {
            if e.kind() != std::io::ErrorKind::NotFound {
                first = first.and(Err(format!("{}: {e}", file.display())));
            }
        }
    }
    let _ = fs::remove_dir_all(paths.opened());
    let _ = fs::remove_dir_all(paths.files());
    let _ = fs::remove_dir_all(paths.state.join("index"));
    first.and(keyring)
}

/// Finishes the erasure that a stop cut in two. The mark names the vault, so
/// that another one that this computer holds since is never touched.
fn go_on_erasing(paths: &Paths, journal: &mut Journal) -> Result<(), String> {
    let Ok(vault) = fs::read_to_string(paths.removed()) else {
        return Ok(());
    };
    let settings = fs::read(paths.settings()).ok();
    let here = settings.and_then(|b| serde_json::from_slice::<Settings>(&b).ok());
    if here.is_some_and(|s| s.vault == vault) {
        journal.clear()?;
        erase_files(paths)?;
    }
    Ok(())
}

/// Where an upload goes. One of a synchronized folder is about an exact state.
fn placed(s: &Session, meta: &Meta) -> Result<(Id, Option<Id>), Stop> {
    match meta.origin.as_ref().and_then(|o| o.exact.as_ref()) {
        Some(exact) => exact.place(s, meta).map_err(Stop::Failed),
        None => destination(s, meta),
    }
}

/// The folder that receives an upload and the file with its name there. The
/// folder is found by its identifier, so that it can be renamed and moved.
fn destination(s: &Session, meta: &Meta) -> Result<(Id, Option<Id>), Stop> {
    let gone = || Stop::Blocked(format!("missing destination: {} is gone", meta.dest));
    let parent = match &meta.folder {
        Some(id) => Id::parse_hex(id).map_err(|_| gone())?,
        None => s.resolve(&meta.dest).map_err(|_| gone())?,
    };
    let folder = s.catalog.nodes.get(&parent).ok_or_else(gone)?;
    if folder.purged || s.catalog.in_trash(parent) {
        return Err(gone());
    }
    if folder.kind != NodeKind::Folder {
        return Err(Stop::Blocked(format!(
            "missing destination: {} is not a folder",
            meta.dest
        )));
    }
    let name = meta.name.as_bytes();
    match s.child(parent, &meta.name) {
        Some(id) if s.catalog.nodes[&id].kind == NodeKind::File => {
            if meta.collision == Collision::Version {
                return Ok((parent, Some(id)));
            }
            Err(Stop::Blocked(format!(
                "name collision: {} came into the folder meanwhile; give this one another \
                 name or make it a new version",
                meta.name
            )))
        }
        Some(_) => Err(Stop::Blocked(format!(
            "name collision: {} is a folder",
            meta.name
        ))),
        None => {
            let alike: Vec<Vec<u8>> = meta.alike.iter().map(|n| n.clone().into()).collect();
            s.check_name(parent, name, None, &alike)
                .map_err(|e| Stop::Blocked(format!("name collision: {}", e.message)))?;
            Ok((parent, None))
        }
    }
}

/// The names of a folder that only look like `name`: both stay exact.
fn beside(have: &[(String, Vec<u8>, Id, NodeKind)], name: &str) -> Vec<String> {
    let key = drive_archive::names::collision_key(name);
    have.iter()
        .filter(|x| x.0 == key && x.1 != name.as_bytes())
        .map(|x| String::from_utf8_lossy(&x.1).into_owned())
        .collect()
}

/// Whether a name is one entry of a folder, and never a way out of it.
fn one_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(std::path::Component::Normal(n)) if n == name)
        && parts.next().is_none()
}

/// The path of an item of the vault as the owner reads it.
fn vault_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    format!("/{}", parts.join("/"))
}

/// The name of one file in a local folder, by the rules of that folder. A
/// device that may contribute can write any bytes as a name. It says why the
/// name differs from the one in the vault, when it does.
fn local_name(node: &Node, dest: &Path) -> Result<(String, Option<String>), String> {
    use drive_recover::destnames::{probe, Assigned, CollisionPolicy, FolderNames};
    use drive_recover::restore::NAME_MAP;
    if let Some(p) = node.name_problem() {
        return Err(format!("{:?}: {}", node.name_text(), p.text()));
    }
    let rules = probe(dest, false);
    let mut names = FolderNames::new(&rules, [NAME_MAP.to_string()]);
    let policy = CollisionPolicy::KeepBoth;
    let (name, why) = match names.assign(&node.name_text(), None, policy, false) {
        Assigned::Write { name, reason, .. } => (name, reason),
        Assigned::SkipExisting { name } => (name, None),
    };
    if one_name(&name) {
        Ok((name, why))
    } else {
        Err(format!("{name:?} is no name for a file here"))
    }
}

/// The partial file of a download, readable by the user only.
fn open_partial(path: &Path) -> Result<fs::File, Stop> {
    drive_system::private::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| Stop::Blocked(format!("denied permission: {}: {e}", path.display())))
}

/// Where each segment starts in the file.
fn offsets(secret: &drive_archive::model::ManifestSecret) -> Vec<u64> {
    let mut at = 0;
    let start = |g: &drive_archive::model::SegmentSecret| {
        let o = at;
        at += g.plaintext_length;
        o
    };
    secret.segments.iter().map(start).collect()
}

/// Adds a file whose name had to change to the name map of its folder. A
/// file of the person with the name of the map is never written over.
fn map_name(meta: &Meta, original: &str, reason: &str) -> std::io::Result<()> {
    use drive_recover::restore::{write_name_map, MapEntry, NAME_MAP};
    let dir = Path::new(&meta.dest);
    match fs::read(dir.join(NAME_MAP)) {
        Ok(b) => {
            let ours = serde_json::from_slice::<Value>(&b)
                .is_ok_and(|v| v["format"] == "drive-restore-name-map/1");
            if !ours {
                return Err(std::io::Error::other("another file has its name"));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    write_name_map(
        dir,
        &[MapEntry {
            written_path: meta.name.clone(),
            original_name: original.as_bytes().to_vec(),
            reason: reason.into(),
            original_location: None,
        }],
        &[meta.name.clone()].into(),
    )
}

/// The name of a file as an earlier version: `name (revision 14).ext`.
fn of_revision(name: &str, revision: u64) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} (revision {revision}).{ext}"),
        _ => format!("{name} (revision {revision})"),
    }
}

fn time_of(ns: i64) -> std::time::SystemTime {
    let d = Duration::from_nanos(ns.unsigned_abs());
    if ns < 0 {
        std::time::UNIX_EPOCH - d
    } else {
        std::time::UNIX_EPOCH + d
    }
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
    /// The name in the vault and why it is another one here.
    mapped: Option<(String, String)>,
}

/// What a folder download makes, folders before what they hold.
struct FolderPlan {
    folders: Vec<PathBuf>,
    files: Vec<PlannedFile>,
    mapped: Vec<drive_recover::restore::MapEntry>,
    /// What is left out, by path, and why.
    skipped: Vec<(String, String)>,
}

/// The file or folder that a request names by `id` or by `path`.
fn item<'a>(s: &'a Session, what: &Value) -> Result<&'a Node, String> {
    if what["id"].is_string() {
        return drive_client::view::node(s, what).map_err(|e| e.message);
    }
    let path = what["path"]
        .as_str()
        .ok_or("the request needs path or id")?;
    let id = s.resolve(path).map_err(|e| e.message)?;
    Ok(&s.catalog.nodes[&id])
}

/// Each read of a large vault makes a copy of it for a moment. The allocator
/// keeps what is free again, which grows to many times the vault after a few
/// thousand uploads, and holds what a lock removed.
fn give_back_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: it takes no pointer, and the allocator locks itself.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Its current version was deleted for good, and older ones are left.
const NOT_CURRENT: &str = "the file has no current version; an earlier one can become the current \
                           one again";

/// A version by its identifier or by the revision that committed it; the
/// current one when the request names none.
fn version_of<'a>(node: &'a Node, which: &Value) -> Result<&'a VersionEntry, String> {
    if which.is_null() {
        return node.current_version().ok_or_else(|| {
            if node.kind == NodeKind::Folder {
                return "it is a folder".into();
            }
            NOT_CURRENT.into()
        });
    }
    node.versions
        .iter()
        .filter(|v| !v.purged)
        .find(|v| match which {
            Value::String(id) => v.version_id.hex() == *id,
            n => n.as_u64() == Some(v.revision),
        })
        .ok_or_else(|| match which.as_u64() {
            Some(r) => format!("the file has no version of revision {r}"),
            None => "the file has no such version any more".into(),
        })
}

/// Authenticates the manifest of a version and pins it for a job.
fn new_download(s: &Session, key: &Identity, f: &PlannedFile) -> Result<NewDownload, String> {
    let secret = version_secret(s, &f.version.manifest_digest, f.version.revision)?.0;
    let meta = Meta {
        source: f.path.clone(),
        dest: f.folder.display().to_string(),
        name: f.name.clone(),
        fingerprint: Fingerprint::default(),
        revision: f.version.revision,
        folder: None,
        collision: Collision::default(),
        started: None,
        beside: None,
        alike: Vec::new(),
        mapped: f.mapped.clone(),
        moved_from: None,
        origin: None,
    };
    Ok(NewDownload {
        meta: Journal::seal(key, &meta),
        size: secret.size,
        version: f.version.version_id,
        manifest: f.version.manifest_digest,
        plain: secret
            .segments
            .iter()
            .map(|g| (g.plaintext_length, g.plaintext_digest))
            .collect(),
    })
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
        skipped: Vec::new(),
    };
    let mut work = vec![(node.id, top.clone())];
    while let Some((id, folder)) = work.pop() {
        let mut names = FolderNames::new(&rules, [NAME_MAP.to_string()]);
        for n in catalog.children(id) {
            if n.trashed.is_some() || n.purged || n.is_system() {
                continue;
            }
            if let Some(p) = n.name_problem() {
                plan.skipped
                    .push((catalog.display_path(n.id), p.text().to_string()));
                continue;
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
                    // The map of the whole folder has it.
                    mapped: None,
                }),
                (NodeKind::File, None) => plan
                    .skipped
                    .push((catalog.display_path(n.id), NOT_CURRENT.into())),
            }
        }
    }
    Ok(plan)
}

/// The manifest secret and the version key of a pinned version.
pub(crate) fn version_secret(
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
    if let Some(free) = crate::hook!("DRIVE_TEST_FREE_BYTES") {
        return free.parse().ok();
    }
    drive_system::disk::free(dir)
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

pub(crate) fn plain_lengths(size: u64, segment: u64) -> Vec<u64> {
    let count = size.div_ceil(segment);
    (0..count)
        .map(|i| (size - i * segment).min(segment))
        .collect()
}

/// The shared views that only read.
pub(crate) const VIEW_READS: &[&str] = &[
    "vault",
    "folder",
    "facts",
    "holds",
    "folders",
    "versions",
    "trashList",
    "search",
    "recent",
    "treePlan",
    "preflight",
    "folderPlacement",
];

/// The refusal of a protected kit without a passphrase; its code on the
/// local interface is `kitProtected`.
pub(crate) const KIT_PROTECTED: &str = "the kit is protected; give its passphrase";

/// Opens a saved kit, and tells whether it is protected.
pub(crate) fn read_kit(
    path: &Path,
    passphrase: Option<SecretString>,
) -> Result<(Kit, bool), String> {
    use drive_archive::kit::KitFile;
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    match (Kit::parse(&text).map_err(|e| e.message)?, passphrase) {
        (KitFile::Open(k), _) => Ok((k, false)),
        (protected, Some(p)) => Ok((protected.unlock(p).map_err(|e| e.message)?, true)),
        _ => Err(KIT_PROTECTED.into()),
    }
}

/// The place of a kit file, taken before the kit exists. Nothing that is
/// there is overwritten, and a place that is not used is given back.
pub(crate) struct KitPlace {
    path: PathBuf,
    file: Option<fs::File>,
}

impl KitPlace {
    fn take(path: &Path) -> Result<Self, String> {
        use std::io::Write;
        let fail = |e: std::io::Error| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!(
                    "{} exists; the kit is never written over a file",
                    path.display()
                )
            } else {
                format!("{}: {e}", path.display())
            }
        };
        let file = drive_system::private::create_new(path).map_err(fail)?;
        let mut place = Self {
            path: path.into(),
            file: Some(file),
        };
        // More than a kit needs, so that a full disk shows now.
        let file = place.file.as_mut().expect("open");
        file.write_all(&[b'\n'; 16 << 10])
            .and_then(|_| file.sync_all())
            .map_err(fail)?;
        Ok(place)
    }

    fn write(mut self, kit: &Kit, passphrase: Option<SecretString>) -> Result<(), String> {
        let text = kit.render(passphrase, None);
        let file = self.file.as_ref().expect("open");
        file.write_full_at(text.as_bytes(), 0)
            .and_then(|_| file.set_len(text.len() as u64))
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        self.file = None;
        Ok(())
    }
}

impl Drop for KitPlace {
    fn drop(&mut self) {
        if self.file.is_some() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn plain_lengths_cover_the_file() {
        assert_eq!(super::plain_lengths(0, 10), Vec::<u64>::new());
        assert_eq!(super::plain_lengths(10, 10), vec![10]);
        assert_eq!(super::plain_lengths(25, 10), vec![10, 10, 5]);
    }

    #[test]
    fn an_earlier_version_has_its_revision_in_the_name() {
        for (name, want) in [
            ("a.tar.gz", "a.tar (revision 3).gz"),
            (".profile", ".profile (revision 3)"),
            ("notes", "notes (revision 3)"),
        ] {
            assert_eq!(super::of_revision(name, 3), want);
        }
    }
}
