//! Reads every file back that nobody checked yet (VerificationRun). One run
//! goes on at a time in each vault, beside the requests, until it is through,
//! a client stops it or the computer locks. Its names are held in memory only.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use drive_archive::catalog::VersionEntry;
use drive_archive::{ArchiveError, ErrorKind, Id};
use drive_client::view::current_files;
use drive_client::SourceHasher;
use serde_json::{json, Value};

use crate::daemon::Daemon;
use crate::held::{unauthorized, Era};

/// How many files that did not verify the state names. A client asks for the
/// rest.
const NAMED: usize = 100;
/// How often a file is tried whose reads end while the service answers.
const TRIES: u32 = 3;

/// How the check of one version ended.
pub(crate) struct Checked {
    pub at: u64,
    pub bytes: u64,
    pub problem: Option<String>,
}

/// Why a check did not end. It says nothing about the file.
pub(crate) enum Cut {
    /// It was stopped, or the computer was locked.
    Stopped,
    /// The storage or the service was not there.
    Away(String),
    /// This device cannot tell.
    Failed(String),
}

impl Cut {
    fn of(e: ArchiveError) -> Self {
        match e.kind == ErrorKind::Access || unauthorized(&e) {
            true => Cut::Away(e.message),
            false => Cut::Failed(e.message),
        }
    }
}

struct File {
    id: Id,
    path: String,
    version: VersionEntry,
}

#[derive(Default)]
struct Found {
    /// The path of the file that is read now.
    reads: Option<String>,
    checked: usize,
    /// The connection is lost, and the run goes on when it is back.
    waits: bool,
    over: bool,
    failed: Vec<Value>,
}

/// A run, or the last one that ended.
pub(crate) struct Run {
    id: Id,
    era: Era,
    all: usize,
    stop: AtomicBool,
    found: Mutex<Found>,
}

impl Run {
    fn show(&self, most: usize) -> Value {
        let f = self.found.lock().expect("found");
        json!({
            "run": self.id.hex(),
            "running": !f.over,
            "stopped": self.stop.load(Ordering::SeqCst),
            "waiting": f.waits,
            "path": f.reads,
            "checked": f.checked,
            "all": self.all,
            "left": self.all - f.checked,
            "failed": f.failed.len(),
            "failures": f.failed.iter().take(most).collect::<Vec<_>>(),
        })
    }
}

impl Daemon {
    /// Reads a version back, checks every window and the whole of it, and
    /// keeps how that ended. One that is cut short keeps nothing.
    pub(crate) fn check_version(
        &self,
        version: &VersionEntry,
        go_on: impl Fn() -> bool,
    ) -> Result<Checked, Cut> {
        let (size, digest) = {
            let s = self.last().map_err(Cut::Failed)?;
            let secret = (|| {
                let m = s.archive.version_manifest(version, &s.history)?;
                let key = s.archive.version_key(m, &s.device_keyring())?;
                m.manifest.open_secret(&key)
            })()
            .map_err(Cut::of)?;
            (secret.size, secret.file_digest)
        };
        let mut whole = SourceHasher::new(u64::MAX);
        let mut at = 0;
        let mut problem = None;
        while at < size {
            if !go_on() {
                return Err(Cut::Stopped);
            }
            match self.read_verified(version, at, (size - at).min(8 << 20)) {
                Ok(b) if !b.is_empty() => {
                    whole.update(&b);
                    at += b.len() as u64;
                }
                Ok(_) => {
                    problem = Some("the version ends early".to_string());
                    break;
                }
                Err(e) => {
                    self.last().map_err(Cut::Failed)?;
                    if let Cut::Away(why) = Cut::of(e.clone()) {
                        return Err(Cut::Away(why));
                    }
                    problem = Some(e.message);
                    break;
                }
            }
        }
        if problem.is_none() && whole.finish().file_digest != digest {
            problem = Some("the whole file does not match its digest".into());
        }
        if !go_on() {
            return Err(Cut::Stopped);
        }
        let kept = self.journal().checked(version.version_id, problem.clone());
        Ok(Checked {
            at: kept.map_err(Cut::Failed)?.at,
            bytes: at,
            problem,
        })
    }

    /// Starts a run over the files that have no kept outcome.
    pub fn verify_all(self: &Arc<Self>) -> Result<Value, String> {
        // Taken before the list, so that a lock in between ends the run.
        let era = self.era();
        let s = self.last()?;
        let mut files = current_files(&s);
        {
            let j = self.journal();
            files.retain(|f| j.check_of(f.2.version_id).is_none());
        }
        let files: Vec<File> = files
            .into_iter()
            .map(|(id, path, version)| File { id, path, version })
            .collect();
        let run = Arc::new(Run {
            id: Id::random(),
            era,
            all: files.len(),
            stop: AtomicBool::new(false),
            found: Mutex::new(Found {
                over: files.is_empty(),
                reads: files.first().map(|f| f.path.clone()),
                ..Found::default()
            }),
        });
        {
            let mut now = self.verifying.lock().expect("verifying");
            if now
                .as_ref()
                .is_some_and(|r| !r.found.lock().expect("found").over)
            {
                return Err("the files are being verified already".into());
            }
            if !self.is_still(&run.era) {
                return Err("the device was locked meanwhile".into());
            }
            *now = Some(run.clone());
        }
        self.bell().ring();
        if !files.is_empty() {
            /// The run is over however its thread ends.
            struct Over(Arc<Daemon>, Arc<Run>);
            impl Drop for Over {
                fn drop(&mut self) {
                    if let Ok(mut f) = self.1.found.lock() {
                        (f.over, f.waits, f.reads) = (true, false, None);
                    }
                    self.0.bell().ring();
                }
            }
            let over = Over(self.clone(), run.clone());
            std::thread::spawn(move || {
                let Over(me, run) = &over;
                me.verify_each(run, &files);
            });
        }
        Ok(run.show(NAMED))
    }

    fn verify_each(&self, run: &Run, files: &[File]) {
        let goes = || !run.stop.load(Ordering::SeqCst) && self.is_still(&run.era);
        let change = |f: &dyn Fn(&mut Found)| {
            f(&mut run.found.lock().expect("found"));
            self.bell().ring();
        };
        for file in files {
            change(&|f| f.reads = Some(file.path.clone()));
            let mut tries = 0;
            loop {
                if !goes() {
                    return;
                }
                match self.check_version(&file.version, goes) {
                    Ok(c) => {
                        change(&|f| {
                            f.checked += 1;
                            if let Some(why) = &c.problem {
                                f.failed.push(json!({
                                    "id": file.id.hex(), "version": file.version.version_id.hex(),
                                    "path": file.path, "at": c.at, "problem": why,
                                }));
                            }
                        });
                        break;
                    }
                    Err(Cut::Stopped) => return,
                    // It stays unverified.
                    Err(Cut::Failed(_)) => break,
                    Err(Cut::Away(_)) => {
                        // Only while the service answers does the file count
                        // as tried.
                        if self.fresh().is_ok() {
                            tries += 1;
                            if tries >= TRIES {
                                break;
                            }
                        }
                        change(&|f| f.waits = true);
                        let since = Instant::now();
                        while goes() && since.elapsed() < Duration::from_secs(5) {
                            std::thread::sleep(Duration::from_millis(200));
                        }
                        change(&|f| f.waits = false);
                    }
                }
            }
        }
    }

    /// Ends the run that goes on. What it checked stays known.
    pub fn verify_stop(&self) -> Value {
        let run = self.verifying.lock().expect("verifying").clone();
        let goes = run.filter(|r| !r.found.lock().expect("found").over);
        if let Some(run) = &goes {
            run.stop.store(true, Ordering::SeqCst);
            // What is read now may take a while to end; its result is lost.
            let mut f = run.found.lock().expect("found");
            (f.over, f.waits, f.reads) = (true, false, None);
        }
        self.bell().ring();
        json!({ "stopped": goes.is_some(), "result": goes.map(|r| r.show(NAMED)) })
    }

    /// The run that goes on or the last one, with every file that failed.
    pub fn verify_found(&self) -> Value {
        self.verifying_shown(usize::MAX)
    }

    /// The same for the state, which stays small.
    pub(crate) fn verify_state(&self) -> Value {
        self.verifying_shown(NAMED)
    }

    fn verifying_shown(&self, most: usize) -> Value {
        let run = self.verifying.lock().expect("verifying").clone();
        run.map_or(Value::Null, |r| r.show(most))
    }

    /// A lock: the run ends, and its names go.
    pub(crate) fn evict_verifying(&self) {
        if let Some(run) = self.verifying.lock().expect("verifying").take() {
            run.stop.store(true, Ordering::SeqCst);
        }
    }
}
