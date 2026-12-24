//! The vault as local files, for `drive-files`: this module gives an open
//! vault its session, its changes and the transfers of the journal, keeps
//! the setting of the mount for each vault, and ends all of it on lock.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use drive_archive::{ArchiveError, ErrorKind};
use drive_client::Session;
use drive_files::mount::Desk;
use drive_files::sealed::Sealed;
use drive_files::{helper, Carried, On, Upload, Vault};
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

/// Which part of the local files made a job, inside its sealed metadata.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Origin {
    /// The name of the request; see `drive_files::Upload`.
    pub tag: String,
    /// The key of a source that is a sealed staging file.
    #[serde(default)]
    pub sealed: Option<String>,
}

/// The setting of a mount: it comes back after each unlock.
#[derive(Clone, Serialize, Deserialize)]
struct Mounting {
    dir: PathBuf,
}

/// What the daemon holds of one vault while it is unlocked.
struct Open {
    desk: Option<Arc<Desk>>,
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
            Self::Plain(f) => f.read_exact_at(buf, at),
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
        let On::Top { started } = u.on;
        let meta = Meta {
            source: u.source.display().to_string(),
            dest,
            name: u.name.clone(),
            fingerprint: Fingerprint::of(&u.source)
                .map_err(|e| ArchiveError::invalid(e.to_string()))?,
            revision: 0,
            folder: Some(u.folder.hex()),
            collision: Collision::Version,
            started: Some(started),
            beside: None,
            alike: Vec::new(),
            mapped: None,
            moved_from: None,
            origin: Some(Origin {
                tag: u.tag.clone(),
                sealed: u.sealed.map(hex::encode),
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
        if !setting(&self.paths, &vault).exists() && !Desk::has_work(&dir) {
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
        let desk = self.desk(vault)?;
        self.look_around(vault);
        let wanted = mounting(&self.paths, vault).filter(|_| desk.dir().is_none());
        if let Some(m) = wanted {
            let due = |o: &mut Open| o.problem.as_ref().is_none_or(|p| p.1 <= Instant::now());
            if self.files.with(vault, due) == Some(true) {
                let done = desk.mount(&m.dir, &program(), &self.paths.runtime);
                let problem = done.err().map(|e| (e, Instant::now() + AGAIN));
                self.files.with(vault, |o| o.problem = problem);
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
            let dir = fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            for own in [&self.paths.state, &self.paths.runtime] {
                let own = fs::canonicalize(own).unwrap_or(own.clone());
                if dir.starts_with(&own) || own.starts_with(&dir) {
                    return Err("this folder holds the files of the drive itself".to_string());
                }
            }
            if self.files.with(&vault, |o| o.space.is_none()) == Some(true) {
                self.files.with(&vault, |o| o.looked = None);
                self.look_around(&vault);
            }
            desk.mount(&dir, &program(), &self.paths.runtime)?;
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
            "problem": problem.flatten(),
        })
    }

    /// Ends every mount before the keys go, and says how many staging files
    /// wait for the next unlock.
    pub(crate) fn close_files(&self) -> usize {
        let open = std::mem::take(&mut *self.files.0.lock().expect("files"));
        let mut staged = 0;
        for desk in open.into_values().filter_map(|o| o.desk) {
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
        });
        let again: Meta = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(again.origin, m.origin);
    }
}
