//! What the daemon holds while it is unlocked: the keys, and the session
//! with the verified history and the decrypted catalog. Nobody waits for the
//! network with one of these locks in hand, so that lock and status always
//! answer at once. A read of the history happens beside the present session
//! and replaces it when it verified; changes take turns.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use drive_archive::{ArchiveError, ErrorKind};
use drive_client::cache::{Cache, Write};
use drive_client::session::SaveState;
use drive_client::state::DeviceState;
use drive_client::{Session, Store};
use drive_remote::http::{Http, Native};
use drive_remote::{RemoteStore, VaultStore};

use crate::daemon::Daemon;
use crate::keystore::Unlocked;
use crate::paths::write_private;
use crate::schedule::{Interactive, Line};

/// The time from one lock to the next. A lock ends the exchanges of its era,
/// and what one of them still brings is dropped.
#[derive(Clone)]
pub(crate) struct Era {
    number: u64,
    stop: Arc<AtomicBool>,
    /// The connections of interactive work, kept between requests.
    http: Arc<dyn Http>,
    /// Whose turn it is to read the history or to change it.
    turn: Arc<Mutex<()>>,
}

impl Era {
    pub(crate) fn number(&self) -> u64 {
        self.number
    }

    pub(crate) fn is(&self, other: &Era) -> bool {
        self.number == other.number
    }

    pub(crate) fn new(number: u64, line: Arc<Line>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let meter = Arc::new(Interactive {
            line,
            stop: stop.clone(),
        });
        Self {
            number,
            stop,
            http: Arc::new(Native::metered(meter)),
            turn: Arc::default(),
        }
    }
}

/// What this device keeps of the vault for its next unlock: nothing while it
/// is locked, and no cache after a write that failed.
#[derive(Default)]
pub(crate) struct Kept {
    cache: Option<Cache>,
    /// The vault as the last session left it, until the service answered.
    /// Nobody sees it before.
    session: Option<Arc<Session>>,
}

/// In every message about a vault that a newer version changed.
pub(crate) const UPDATE: &str = "update this app";

pub(crate) const LOCKED: &str = "the device is locked";
pub(crate) const NO_VAULT: &str =
    "there is no vault on this computer; create one, or pair this device with one";
pub(crate) const REMOVED: &str =
    "a device with full access removed this device from the vault; pair it again to use the vault here";
pub(crate) const AWAY: &str = "the service is not reachable; try again";

/// The service refused the account session, not the device.
pub(crate) fn unauthorized(e: &ArchiveError) -> bool {
    e.kind == ErrorKind::Authentication && e.message.contains("refused: unauthorized")
}

impl Daemon {
    /// Whether no lock came since `era`.
    pub(crate) fn is_still(&self, era: &Era) -> bool {
        !self.is_locked() && self.era().number == era.number
    }

    pub(crate) fn era(&self) -> Era {
        self.era.lock().expect("era").clone()
    }

    /// The service as this device, for interactive work: it gives up early
    /// and ends on lock.
    pub(crate) fn device_remote(&self) -> Result<RemoteStore, String> {
        self.remote_in(&self.era())
    }

    fn remote_in(&self, era: &Era) -> Result<RemoteStore, String> {
        let mut r = self.remote_over(era.http.clone())?;
        r.backoff.attempts = r.backoff.attempts.min(2);
        Ok(r)
    }

    /// The session that was verified last. It never waits for the network.
    pub(crate) fn last(&self) -> Result<Arc<Session>, String> {
        if self.is_locked() {
            return Err(self.shut().into());
        }
        let session = self.session.lock().expect("session");
        session.clone().ok_or_else(|| AWAY.into())
    }

    /// Why there are no keys at hand.
    fn shut(&self) -> &'static str {
        if self.paths.removed().exists() {
            REMOVED
        } else if self.paths.keystore().exists() {
            LOCKED
        } else {
            NO_VAULT
        }
    }

    /// The session that knows a path: the last one, or a new one when another
    /// device may have made it since.
    pub(crate) fn finding(&self, path: &str) -> Result<Arc<Session>, String> {
        let s = self.last()?;
        if s.resolve(path).is_ok() || self.away.load(Ordering::SeqCst) {
            return Ok(s);
        }
        Ok(self.fresh().unwrap_or(s))
    }

    /// As [`Self::finding`], for a request that names a path or an identifier.
    pub(crate) fn asked(&self, what: &serde_json::Value) -> Result<Arc<Session>, String> {
        match what["path"].as_str() {
            Some(path) if !what["id"].is_string() => self.finding(path),
            _ => self.last(),
        }
    }

    /// What this device verified, to compare something with: after a new read
    /// of the history, or, while the service is away, as it was left.
    pub(crate) fn for_comparison(&self) -> Result<Arc<Session>, String> {
        let why = match self.fresh() {
            Ok(s) => return Ok(s),
            Err(e) => e.message,
        };
        let kept = || self.kept.lock().expect("kept").session.clone();
        (self.last().ok().or_else(kept)).ok_or_else(|| {
            format!("this computer has nothing verified to compare the files with: {why}")
        })
    }

    pub(crate) fn has_session(&self) -> bool {
        self.session.lock().expect("session").is_some()
    }

    /// The session after a new read of the history.
    pub(crate) fn fresh(&self) -> Result<Arc<Session>, ArchiveError> {
        let era = self.era();
        let _turn = era.turn.lock().expect("turn");
        let next = self.read(&era)?;
        self.install(&era, next).map_err(ArchiveError::invalid)
    }

    /// Runs `f` on a session with a new read of the history. Its changes are
    /// signed revisions; two of them never run at once.
    pub(crate) fn changing<T, E: From<ArchiveError>>(
        &self,
        f: impl FnOnce(&mut Session) -> Result<T, E>,
    ) -> Result<T, E> {
        let era = self.era();
        let _turn = era.turn.lock().expect("turn");
        let mut s = self.read(&era)?;
        let done = f(&mut s);
        // Also after a failure: an earlier step may have changed the head.
        // After a lock nothing is kept, but a change that was made was made.
        let _ = self.install(&era, s);
        done
    }

    /// The store and the device state of a vault whose history may not open.
    pub(crate) fn unread(&self) -> Result<(VaultStore, DeviceState), String> {
        let state = self.device_state()?;
        let vault = state.vault();
        let remote = self.device_remote()?;
        Ok((VaultStore { remote, vault }, state))
    }

    /// Opens a vault whose history did not open, with what the owner decided
    /// about it, and goes on with that session.
    pub(crate) fn settled(
        &self,
        f: impl FnOnce(Arc<VaultStore>, DeviceState) -> Result<Session, ArchiveError>,
    ) -> Result<Arc<Session>, ArchiveError> {
        let era = self.era();
        let _turn = era.turn.lock().expect("turn");
        let (store, state) = self.unread().map_err(ArchiveError::invalid)?;
        let mut s = f(Arc::new(store), state)?;
        s.segment_bytes = self.segment_bytes;
        let s = self.install(&era, s).map_err(ArchiveError::invalid)?;
        *self.warning.lock().expect("warning") = None;
        Ok(s)
    }

    /// A change by the person, with the service at hand.
    pub(crate) fn owner_session<T>(
        &self,
        f: impl FnOnce(&mut Session, &RemoteStore) -> Result<T, String>,
    ) -> Result<T, String> {
        let remote = self.device_remote()?;
        self.changing(|s| f(s, &remote).map_err(ArchiveError::invalid))
            .map_err(|e| e.message)
    }

    /// Reads the history again, then runs `f` beside all other work.
    pub(crate) fn reading<T>(
        &self,
        f: impl FnOnce(&Session, &RemoteStore) -> Result<T, String>,
    ) -> Result<T, String> {
        let s = self.fresh().map_err(|e| e.message)?;
        f(&s, &self.device_remote()?)
    }

    /// Reads the history and verifies it on top of what this device knows.
    /// The caller holds its turn. A history that was rolled back or replaced
    /// is kept as a warning: it is never a network problem.
    fn read(&self, era: &Era) -> Result<Session, ArchiveError> {
        if self.is_locked() {
            return Err(ArchiveError::invalid(self.shut()));
        }
        let mut read = self.read_once(era);
        if let Err(e) = &read {
            if unauthorized(e) && self.renew_refused() {
                read = self.read_once(era);
            }
        }
        if self.era().number != era.number {
            // What a request from before the lock says is of no use now.
            return read;
        }
        match &read {
            Ok(s) => {
                self.away.store(false, Ordering::SeqCst);
                self.denied.store(false, Ordering::SeqCst);
                *self.refused.lock().expect("refused") = None;
                *self.warning.lock().expect("warning") = s.warning();
            }
            // The signed history says so, and never the service alone.
            Err(e) if e.kind == ErrorKind::Removed => {
                if let Err(e) = self.erase() {
                    eprintln!("not everything of the removed device is erased: {e}");
                }
                return Err(ArchiveError::new(ErrorKind::Removed, REMOVED));
            }
            Err(e) => {
                self.away
                    .store(e.kind == ErrorKind::Access, Ordering::SeqCst);
                self.denied
                    .store(e.message.contains("grantDenied"), Ordering::SeqCst);
                if e.message.contains("security warning")
                    || e.message.contains("history of this vault forks")
                    || e.message.contains(UPDATE)
                {
                    *self.warning.lock().expect("warning") = Some(e.message.clone());
                }
            }
        }
        read
    }

    fn store_in(&self, era: &Era, state: &DeviceState) -> Result<VaultStore, ArchiveError> {
        Ok(VaultStore {
            remote: self.remote_in(era).map_err(ArchiveError::invalid)?,
            vault: state.vault(),
        })
    }

    fn read_once(&self, era: &Era) -> Result<Session, ArchiveError> {
        let known = self.session.lock().expect("session").clone();
        // The first read after an unlock goes on from what the last session
        // left. A lock ends the request that this waits for.
        let first = known.is_none();
        let (store, before) = match known {
            Some(s) => (s.store.clone(), Some(s)),
            None => match self.opened_from_cache(era)? {
                Some(s) => (s.store.clone(), Some(s)),
                None => {
                    let state = self.device_state().map_err(ArchiveError::invalid)?;
                    let store: Arc<dyn Store> = Arc::new(self.store_in(era, &state)?);
                    (store, None)
                }
            },
        };
        let state = match &before {
            Some(s) => s.state.clone(),
            None => self.device_state().map_err(ArchiveError::invalid)?,
        };
        let source = drive_client::session::read_source(store.as_ref(), &state)?;
        if self.era().number != era.number {
            return Err(ArchiveError::invalid(LOCKED));
        }
        let clock = drive_client::system_clock;
        let mut s = Session::open_on(store, source, state, clock, before.as_deref())?;
        s.segment_bytes = self.segment_bytes;
        s.save = Some(self.save_state());
        if first {
            // Another device may wait for its keys. The next unlock tries it
            // again when it fails.
            if let Ok(remote) = self.remote_in(era) {
                if let Err(e) = drive_remote::send_missing_keys(&s, &remote) {
                    eprintln!("the keys of another device were not sent: {e}");
                }
            }
        }
        Ok(s)
    }

    /// The vault as the last session of this device left it, with the store
    /// that knows its records.
    fn opened_from_cache(&self, era: &Era) -> Result<Option<Arc<Session>>, ArchiveError> {
        // Also while the service is away it is opened only once.
        if let Some(s) = &self.kept.lock().expect("kept").session {
            return Ok(Some(s.clone()));
        }
        let state = self.device_state().map_err(ArchiveError::invalid)?;
        let store = Arc::new(self.store_in(era, &state)?);
        let path = self.paths.vault_cache();
        let new = Cache::new(&state);
        let clock = drive_client::system_clock;
        let opened = std::fs::read(&path).ok().and_then(|bytes| {
            let o = Cache::open(&bytes, store, state, clock)?;
            if o.length < bytes.len() {
                let file = std::fs::OpenOptions::new().write(true).open(&path);
                file.and_then(|f| f.set_len(o.length as u64)).ok()?;
            }
            Some(o)
        });
        let kept = match opened {
            Some(o) => Kept {
                cache: Some(o.cache),
                session: Some(Arc::new(o.session)),
            },
            None => Kept {
                cache: new,
                session: None,
            },
        };
        let session = kept.session.clone();
        self.keep_vault(era, kept);
        Ok(session)
    }

    /// Keeps these, unless the device was locked since `era`.
    fn keep_vault(&self, era: &Era, new: Kept) {
        let mut kept = self.kept.lock().expect("kept");
        if self.era().number == era.number {
            *kept = new;
        }
    }

    /// Writes what this session verified for the next unlock. Without it
    /// that one only takes longer, so a failure is no problem of the change.
    /// The caller holds its turn; a lock meanwhile does not wait for this.
    fn keep_session(&self, era: &Era, s: &Session) {
        let Some(mut c) = std::mem::take(&mut *self.kept.lock().expect("kept")).cache else {
            return;
        };
        let path = self.paths.vault_cache();
        let done = match c.write(s) {
            Write::Nothing => Ok(()),
            Write::Whole(bytes) => write_private(&path, &bytes),
            Write::More(bytes) => std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .and_then(|mut f| std::io::Write::write_all(&mut f, &bytes))
                .map_err(|e| e.to_string()),
        };
        if let Err(e) = done {
            eprintln!("the next unlock reads the whole vault again: {e}");
            let _ = std::fs::remove_file(&path);
            return;
        }
        let kept = Kept {
            cache: Some(c),
            session: None,
        };
        self.keep_vault(era, kept);
    }

    /// Saves the device state in the middle of a change: new keys of the
    /// vault are on the disk before the revision that needs them.
    pub(crate) fn save_state(&self) -> SaveState {
        let (keys, path) = (self.keys.clone(), self.paths.keystore());
        Arc::new(move |state| {
            let mut keys = keys.lock().expect("keys");
            let k = keys.as_mut().ok_or(LOCKED).map_err(ArchiveError::invalid)?;
            k.keep_device(&path, state).map_err(ArchiveError::invalid)
        })
    }

    /// Makes a session the present one and saves its head, unless the device
    /// was locked since `era`.
    fn install(&self, era: &Era, s: Session) -> Result<Arc<Session>, String> {
        // Before the head is saved, so that the cache never ends before it.
        self.keep_session(era, &s);
        let mut session = self.session.lock().expect("session");
        if self.era().number != era.number {
            return Err(LOCKED.into());
        }
        let mut keys = self.keys.lock().expect("keys");
        let k = keys.as_mut().ok_or(LOCKED)?;
        // On a full disk the vault still opens; the next read tries again.
        if let Err(e) = k.keep_device(&self.paths.keystore(), &s.state) {
            eprintln!("the last verified head was not saved: {e}");
        }
        let s = Arc::new(s);
        *session = Some(s.clone());
        self.bell().ring();
        self.freed.store(true, Ordering::SeqCst);
        Ok(s)
    }

    /// Forgets the open vault but not the keys: the account signed out.
    pub(crate) fn drop_session(&self) {
        *self.session.lock().expect("session") = None;
        self.wake();
        for d in self.shares.daemons() {
            d.drop_session();
        }
    }

    /// Goes on with the new account session after a sign-in.
    pub(crate) fn signed_in(&self) {
        *self.refused.lock().expect("refused") = None;
        self.use_token();
        self.go_on();
        for d in self.shares.daemons() {
            d.signed_in();
        }
    }

    /// Removes the keys and everything decrypted. It waits for nothing:
    /// exchanges that run end by themselves, and their results are dropped.
    pub(crate) fn evict(&self) {
        {
            let mut era = self.era.lock().expect("era");
            era.stop.store(true, Ordering::SeqCst);
            *era = Era::new(era.number + 1, self.line());
        }
        *self.session.lock().expect("session") = None;
        *self.kept.lock().expect("kept") = Kept::default();
        *self.keys.lock().expect("keys") = None;
        *self.views.lock().expect("views") = Default::default();
        *self.indexing.lock().expect("indexing") = Default::default();
        self.metas.lock().expect("metas").clear();
        self.evict_import();
        self.evict_restore();
        self.drill_stop();
        self.evict_verifying();
        self.freed.store(true, Ordering::SeqCst);
        self.bell().ring();
    }

    /// Opens the keys, unless the device was locked since `era`.
    pub(crate) fn admit(&self, era: &Era, keys: Unlocked) -> Result<(), String> {
        let now = self.era.lock().expect("era");
        if now.number != era.number {
            return Err("the device was locked again meanwhile".into());
        }
        *self.keys.lock().expect("keys") = Some(keys);
        Ok(())
    }

    fn device_state(&self) -> Result<DeviceState, String> {
        self.read_keys(|k| Ok(k.contents.device.clone()))
    }

    /// Runs `f` on the unlocked keystore, which it does not change.
    pub(crate) fn read_keys<T>(
        &self,
        f: impl FnOnce(&Unlocked) -> Result<T, String>,
    ) -> Result<T, String> {
        let keys = self.keys.lock().expect("keys");
        f(keys.as_ref().ok_or_else(|| self.shut())?)
    }

    /// Runs `f` on the unlocked keystore and saves it after.
    pub(crate) fn change_keys<T>(
        &self,
        f: impl FnOnce(&mut Unlocked, &Path) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut keys: MutexGuard<Option<Unlocked>> = self.keys.lock().expect("keys");
        let k = keys.as_mut().ok_or_else(|| self.shut())?;
        let r = f(k, &self.paths.keystore())?;
        k.save(&self.paths.keystore())?;
        Ok(r)
    }
}
