//! The restore of a vault from its kit and its storage into a folder
//! (RecoveredRestore), with the library of the recovery reader. It needs no
//! vault on this computer. A private file keeps the places and the state,
//! and no key; what was written is in the journal of the reader, in the
//! folder itself.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use age::secrecy::SecretString;
use drive_recover::destnames::CollisionPolicy;
use drive_recover::outcome::Outcomes;
use drive_recover::restore::{
    self, free_space, look, restore_watched, Amount, RestoreOptions, Watch, JOURNAL_DIR,
};
use drive_recover::{outcomes_of, Opened};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::daemon::{read_kit, Daemon};
use crate::old::{is_away, reasons, Closed, Place, NEEDS_KEYS};
use crate::paths::write_private;

/// As long as the reader tries.
const PATIENCE: Duration = drive_recover::s3::PATIENCE;
/// A restore that began looks again for its storage.
const RETRY: Duration = Duration::from_secs(60);
/// The reasons and the entries of one answer.
const PAGE: usize = 200;
/// The outcome of the last run, beside the journal of the reader: the names
/// of files stay in the folder that holds them anyway.
const OUTCOME: &str = "outcome.json";

/// What was asked for.
#[derive(Clone, Serialize, Deserialize)]
struct Request {
    #[serde(flatten)]
    place: Place,
    destination: Option<PathBuf>,
    /// A saved head checkpoint, which shows a rollback.
    checkpoint: Option<PathBuf>,
    path: Option<String>,
    current_only: bool,
    include_trash: bool,
    ignore_space: bool,
    check: bool,
    /// The folder is made and belongs to this restore.
    began: bool,
}

impl Request {
    fn options(&self) -> RestoreOptions {
        RestoreOptions {
            output: self.destination.clone().unwrap_or_default(),
            path: self.path.clone(),
            version_revision: None,
            current_only: self.current_only,
            include_trash: self.include_trash,
            include_system: false,
            collision: CollisionPolicy::Skip,
            windows_names: false,
            salvage: false,
            ignore_space: self.ignore_space,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Kept {
    state: String,
    reason: String,
    request: Option<Request>,
}

/// The outcome of a look or of a restore, in the words of the reader.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Verdict {
    outcome: String,
    code: i32,
    problems: Vec<(String, i32, String)>,
    not_restored: Vec<String>,
    renamed: usize,
    trash_left: usize,
    written: Amount,
}

impl Verdict {
    fn of(out: &Outcomes) -> Self {
        let all = out.sorted();
        let first = all.first().map(|(o, _)| o.name());
        Self {
            outcome: first.unwrap_or("complete").into(),
            code: out.exit_code(),
            problems: all
                .into_iter()
                .map(|(o, why)| (o.name().into(), o.code(), why))
                .collect(),
            ..Self::default()
        }
    }
}

/// The one restore of this computer.
#[derive(Default)]
pub(crate) struct Restore {
    kept: Kept,
    passphrase: Option<SecretString>,
    old: Option<Arc<Opened>>,
    /// What the vault holds, as the answer gives it.
    holds: Value,
    /// Free bytes at the destination, as the last look or run found them. An
    /// answer never waits for a disk.
    free: Option<u64>,
    branches: Value,
    result: Option<Verdict>,
    /// Files and bytes that are done, and all.
    done: (Amount, Amount),
    run: Option<Arc<Run>>,
    retry: Option<Instant>,
    loaded: bool,
}

impl Restore {
    fn active(&self) -> bool {
        self.kept.request.is_some() && !matches!(&self.kept.state[..], "complete" | "canceled")
    }

    fn set(&mut self, state: &str, reason: &str) {
        self.kept.state = state.into();
        self.kept.reason = reason.into();
    }

    /// The numbers of a run outlive it.
    fn stop(&mut self) {
        if let Some(run) = self.run.take() {
            run.stop.store(true, Ordering::SeqCst);
            let now = run.amounts();
            // One that only looked, or never began to write, counted nothing.
            if now.1 != Amount::default() {
                self.done = now;
            }
        }
    }
}

/// A run of the reader, as it is watched.
#[derive(Default)]
struct Run {
    stop: AtomicBool,
    /// It was given up: nobody goes on with the parts of files.
    canceled: AtomicBool,
    /// Where it writes, once it does.
    output: Mutex<Option<PathBuf>>,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    all: Amount,
    done: Amount,
    /// Of the file that is written now.
    part: u64,
    /// Where the present measure of the speed began.
    since: Option<(Instant, u64)>,
    speed: u64,
}

impl Now {
    fn moved(&mut self) {
        let bytes = self.done.1 + self.part;
        match self.since {
            Some((at, _)) if at.elapsed() < Duration::from_secs(2) => {}
            Some((at, had)) => {
                let millis = at.elapsed().as_millis().max(1) as u64;
                self.speed = bytes.saturating_sub(had) * 1000 / millis;
                self.since = Some((Instant::now(), bytes));
            }
            None => self.since = Some((Instant::now(), bytes)),
        }
    }
}

impl Run {
    fn amounts(&self) -> (Amount, Amount) {
        let n = self.now.lock().expect("progress");
        ((n.done.0, n.done.1 + n.part), n.all)
    }
}

/// The reader tells its progress here.
struct Watched<'a>(&'a Run, &'a Daemon);

impl Watch for Watched<'_> {
    fn begin(&self, left: Amount, all: Amount, _: Option<u64>) {
        let mut n = self.0.now.lock().expect("progress");
        n.all = all;
        n.done = (all.0 - left.0, all.1 - left.1);
        n.moved();
    }

    fn file(&self, _: &str) {
        self.0.now.lock().expect("progress").part = 0;
    }

    fn part(&self, written: u64) {
        let mut n = self.0.now.lock().expect("progress");
        n.part = written;
        n.moved();
        drop(n);
        if written > 0 {
            self.1.fault("restore-in-a-file");
        }
    }

    fn done(&self, bytes: u64) {
        let mut n = self.0.now.lock().expect("progress");
        n.part = 0;
        n.done = (n.done.0 + 1, n.done.1 + bytes);
        drop(n);
        self.1.fault("restore-after-a-file");
    }

    fn stopped(&self) -> bool {
        self.0.stop.load(Ordering::SeqCst)
    }
}

/// The real path of what exists of `path`, with the rest.
fn real(path: &Path) -> PathBuf {
    match (fs::canonicalize(path), path.parent(), path.file_name()) {
        (Ok(p), ..) => p,
        (Err(_), Some(parent), Some(name)) => real(parent).join(name),
        _ => path.to_path_buf(),
    }
}

/// Whether a restore may begin in this folder: it is new or empty, and
/// apart from the storage that is read.
fn may_begin(destination: &Path, place: &Place) -> Result<(), String> {
    let shown = destination.display();
    if !destination.is_absolute() {
        return Err(format!("{shown} is no full path"));
    }
    let to = real(destination);
    for s in place
        .sources
        .iter()
        .filter(|s| !s.source.starts_with("s3://"))
    {
        let from = real(Path::new(&s.source));
        if to.starts_with(&from) || from.starts_with(&to) {
            return Err(format!(
                "{shown} and the storage of the old vault must be apart from each other"
            ));
        }
    }
    let list = match fs::read_dir(destination) {
        Ok(list) => list,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{shown}: {e}")),
    };
    for e in list {
        let e = e.map_err(|e| format!("{shown}: {e}"))?;
        // Made for a restore that then never began.
        let ours = e.file_name() == JOURNAL_DIR
            && fs::read_dir(e.path()).is_ok_and(|mut d| d.next().is_none());
        if !ours {
            return Err(format!(
                "{shown} is not empty; choose a new or an empty folder"
            ));
        }
    }
    Ok(())
}

/// Free bytes where a folder is, or where it will be made.
fn free_at(path: &Path) -> Option<u64> {
    path.ancestors().find(|p| p.exists()).and_then(free_space)
}

/// How a run ended that nobody stopped.
enum End {
    State(&'static str, String),
    Outcome(Box<Verdict>),
}

impl Daemon {
    /// Looks at an old vault with `check`, or restores it into a folder.
    pub fn restore_start(
        &self,
        req: &Value,
        passphrase: Option<SecretString>,
    ) -> Result<Value, String> {
        let (place, _) = Place::of(req, passphrase.clone())?;
        let path = |k: &str| req[k].as_str().map(PathBuf::from);
        let request = Request {
            destination: path("destination"),
            checkpoint: path("checkpoint"),
            path: req["path"].as_str().map(str::to_string),
            current_only: req["currentOnly"] == true,
            include_trash: req["includeTrash"] == true,
            ignore_space: req["ignoreSpace"] == true,
            check: req["check"] == true,
            began: false,
            place,
        };
        match &request.destination {
            Some(d) => may_begin(d, &request.place)?,
            None if !request.check => return Err("name the folder to restore into".into()),
            None => {}
        }
        {
            let mut r = self.loaded_restore();
            // One that ended with something missing gives way to a new one.
            if r.active() && r.kept.state != "incomplete" {
                return Err(format!(
                    "a restore is {} already; cancel it first to start another one",
                    r.kept.state
                ));
            }
            *r = Restore {
                kept: Kept {
                    request: Some(request),
                    ..Kept::default()
                },
                passphrase,
                loaded: true,
                ..Restore::default()
            };
            r.set("reading", "");
            self.keep_restore(&r)?;
        }
        self.wake();
        self.restore_status(0)
    }

    pub fn restore_status(&self, from: u64) -> Result<Value, String> {
        let r = self.loaded_restore();
        let Some(q) = &r.kept.request else {
            return Err("nothing was restored on this computer".into());
        };
        let (done, all) = r.run.as_ref().map_or(r.done, |run| run.amounts());
        let speed = r
            .run
            .as_ref()
            .map(|run| run.now.lock().expect("progress").speed);
        let none = Verdict::default();
        let result = r.result.as_ref();
        let x = result.unwrap_or(&none);
        let from = from as usize;
        let problem = |(outcome, code, reason): &(String, i32, String)| json!({ "outcome": outcome, "code": code, "reason": reason });
        Ok(json!({
            "state": r.kept.state, "reason": r.kept.reason, "active": r.active(),
            "kit": q.place.kit.display().to_string(), "kitProtected": q.place.protected,
            "destination": q.destination.as_ref().map(|d| d.display().to_string()),
            "sources": q.place.shown(),
            "currentOnly": q.current_only, "includeTrash": q.include_trash,
            "free": r.free,
            "holds": r.holds, "branches": r.branches,
            "files": all.0, "filesDone": done.0, "bytes": all.1, "bytesDone": done.1,
            "bytesPerSecond": speed,
            "outcome": result.map(|x| json!({ "name": x.outcome, "code": x.code })),
            "problemCount": x.problems.len(),
            "problems": x.problems.iter().skip(from).take(PAGE).map(problem).collect::<Vec<_>>(),
            "notRestoredCount": x.not_restored.len(),
            "notRestored": x.not_restored.iter().skip(from).take(PAGE).collect::<Vec<_>>(),
            "renamed": x.renamed, "trashLeft": x.trash_left,
        }))
    }

    /// The state alone.
    pub(crate) fn restore_state(&self) -> Value {
        match self.restore.try_lock() {
            Ok(r) if !r.kept.state.is_empty() => json!(r.kept.state),
            _ => Value::Null,
        }
    }

    pub fn restore_pause(&self) -> Result<Value, String> {
        {
            let mut r = self.active_restore()?;
            if r.kept.state == "incomplete" {
                return Err("the restore has ended".into());
            }
            r.stop();
            r.set("paused", "");
            self.keep_restore(&r)?;
        }
        self.restore_status(0)
    }

    /// Goes on after a pause, a look, a question or an incomplete outcome.
    /// The request can name what was missing: a destination, a branch, other
    /// sources or the passphrase. With `check` it only looks again, which is
    /// possible until files are written.
    pub fn restore_resume(
        &self,
        req: &Value,
        passphrase: Option<SecretString>,
    ) -> Result<Value, String> {
        // The kit and the disks are looked at without the lock: a protected
        // kit takes a second, and a disk that is away much longer.
        let (mut q, known, opened, state) = {
            let r = self.active_restore()?;
            let q = r.kept.request.clone().expect("active");
            (
                q,
                r.passphrase.clone(),
                r.old.is_some(),
                r.kept.state.clone(),
            )
        };
        let given = passphrase.or(known);
        let changed = q.place.change(req)?;
        if q.place.needs_keys() {
            return Err(NEEDS_KEYS.into());
        }
        if let Some(d) = req["destination"].as_str().map(PathBuf::from) {
            if q.began && q.destination.as_ref() != Some(&d) {
                return Err("the restore began in another folder; cancel it first".into());
            }
            q.destination = Some(d);
        }
        q.ignore_space |= req["ignoreSpace"] == true;
        let check = req["check"] == true;
        for (key, choice) in [
            ("currentOnly", &mut q.current_only),
            ("includeTrash", &mut q.include_trash),
        ] {
            match req[key].as_bool() {
                Some(on) if on != *choice && q.began => {
                    return Err("the restore began with another choice; cancel it first".into())
                }
                Some(on) => *choice = on,
                None => {}
            }
        }
        if check && q.began {
            return Err("files are written already; a look is not possible any more".into());
        }
        match &q.destination {
            None if check => {}
            None => return Err("name the folder to restore into".into()),
            Some(d) if !q.began => may_begin(d, &q.place)?,
            Some(_) => {}
        }
        // An incomplete one reads the storage again: it may be whole now.
        let again = changed || state == "incomplete";
        if again || !opened {
            read_kit(&q.place.kit, given.clone())?;
        }
        {
            let mut r = self.active_restore()?;
            if r.kept.state != state {
                return Err("the restore went on meanwhile; look at its state".into());
            }
            q.check = check;
            q.began = r.kept.request.as_ref().is_some_and(|q| q.began);
            r.kept.request = Some(q);
            r.passphrase = given;
            r.retry = None;
            if again {
                r.stop();
                r.old = None;
            }
            if r.run.is_none() {
                r.set("reading", "");
            }
            self.keep_restore(&r)?;
        }
        self.wake();
        self.restore_status(0)
    }

    /// Gives the restore up. The files that are whole stay.
    pub fn restore_cancel(&self) -> Result<Value, String> {
        {
            let mut r = self.active_restore()?;
            let q = r.kept.request.clone().expect("active");
            match &r.run {
                // The run removes its parts when it has stopped.
                Some(run) => run.canceled.store(true, Ordering::SeqCst),
                None => remove_parts(&q),
            }
            r.stop();
            r.set("canceled", "");
            (r.old, r.passphrase) = (None, None);
            self.keep_restore(&r)?;
        }
        self.restore_status(0)
    }

    fn active_restore(&self) -> Result<MutexGuard<'_, Restore>, String> {
        let r = self.loaded_restore();
        match r.active() {
            true => Ok(r),
            false => Err("no restore is going on".into()),
        }
    }

    // -- What is kept --------------------------------------------------------------

    fn loaded_restore(&self) -> MutexGuard<'_, Restore> {
        let mut r = self.restore.lock().expect("restore");
        if r.loaded {
            return r;
        }
        r.loaded = true;
        let file = fs::read(self.paths.old_vault("restore")).ok();
        if let Some(kept) = file.and_then(|b| serde_json::from_slice::<Kept>(&b).ok()) {
            r.kept = kept;
        }
        let Some(q) = r.kept.request.clone() else {
            return r;
        };
        match &r.kept.state[..] {
            "complete" | "incomplete" => {
                let to = q.destination.unwrap_or_default();
                let result = fs::read(to.join(JOURNAL_DIR).join(OUTCOME)).ok();
                r.result = result.and_then(|b| serde_json::from_slice(&b).ok());
                let written = r.result.as_ref().map_or((0, 0), |x| x.written);
                r.done = (written, written);
            }
            "paused" | "blocked" | "canceled" | "needsBranch" => {}
            _ => {
                // The answer of a look is gone with the daemon.
                let (state, why) = q.place.after_restart();
                r.set(state, why);
            }
        }
        r
    }

    fn keep_restore(&self, r: &Restore) -> Result<(), String> {
        let mut kept = r.kept.clone();
        // A reason can hold names of the vault.
        kept.reason = String::new();
        if let Some(q) = kept.request.as_mut() {
            q.place = q.place.without_keys();
        }
        let bytes = serde_json::to_vec(&kept).expect("a restore");
        write_private(&self.paths.old_vault("restore"), &bytes)
    }

    /// A lock takes the opened vault out of memory. A kit without a
    /// passphrase is on the disk as it is, and is read again.
    pub(crate) fn evict_restore(&self) {
        let mut r = self.restore.lock().expect("restore");
        r.stop();
        (r.old, r.passphrase) = (None, None);
        let protected = r.kept.request.as_ref().is_some_and(|q| q.place.protected);
        if matches!(
            &r.kept.state[..],
            "reading" | "restoring" | "waitingForStorage"
        ) {
            match protected {
                true => r.set("needsPassphrase", crate::daemon::KIT_PROTECTED),
                false => r.set("reading", ""),
            }
        }
    }

    // -- The work ------------------------------------------------------------------

    pub(crate) fn restore_due(self: &Arc<Self>) {
        let run = {
            let mut r = self.loaded_restore();
            let due = match &r.kept.state[..] {
                "reading" | "restoring" => true,
                "waitingForStorage" => r.retry.is_none_or(|at| at <= Instant::now()),
                _ => false,
            };
            if !due || r.run.is_some() {
                return;
            }
            let run = Arc::new(Run::default());
            r.run = Some(run.clone());
            run
        };
        let mine = run.clone();
        let began = self.beside("restore", move |me| {
            struct Ended(Arc<Daemon>, Arc<Run>);
            impl Drop for Ended {
                fn drop(&mut self) {
                    if let Ok(mut r) = self.0.restore.lock() {
                        if r.run.as_ref().is_some_and(|x| Arc::ptr_eq(x, &self.1)) {
                            r.stop();
                            if std::thread::panicking() {
                                r.set("blocked", "the restore stopped by a fault of the program");
                            }
                        }
                    }
                    self.0.wake();
                }
            }
            let ended = Ended(me.clone(), mine);
            if let Some(end) = me.run_restore(&ended.1) {
                me.restore_ended(&ended.1, end);
                crate::hooks::linger();
            }
            let output = ended.1.output.lock().expect("output").take();
            if let Some(to) = output.filter(|_| ended.1.canceled.load(Ordering::SeqCst)) {
                restore::remove_parts(&to);
            }
        });
        // An earlier run may still be on its way out.
        if !began {
            let mut r = self.restore.lock().expect("restore");
            if r.run.as_ref().is_some_and(|x| Arc::ptr_eq(x, &run)) {
                r.run = None;
            }
        }
    }

    /// Changes the restore, unless somebody stopped this run.
    fn restore_with<T>(&self, run: &Arc<Run>, f: impl FnOnce(&mut Restore) -> T) -> Option<T> {
        let mut r = self.restore.lock().expect("restore");
        let mine = r.run.as_ref().is_some_and(|x| Arc::ptr_eq(x, run));
        mine.then(|| f(&mut r))
    }

    fn restore_ended(&self, run: &Arc<Run>, end: End) {
        self.restore_with(run, |r| {
            match end {
                End::State(state, why) => {
                    if state == "waitingForStorage" {
                        r.retry = Some(Instant::now() + RETRY);
                    }
                    r.set(state, &why);
                }
                End::Outcome(result) => {
                    let to = r.kept.request.as_ref().and_then(|q| q.destination.clone());
                    let file = to.unwrap_or_default().join(JOURNAL_DIR).join(OUTCOME);
                    let _ = write_private(&file, &serde_json::to_vec(&result).expect("a result"));
                    r.set(
                        if result.code == 0 {
                            "complete"
                        } else {
                            "incomplete"
                        },
                        "",
                    );
                    r.result = Some(*result);
                    (r.old, r.passphrase) = (None, None);
                }
            }
            // The run ends together with its state: who asks for more right
            // after it finds nothing at work, and is not passed over.
            r.stop();
            if let Err(e) = self.keep_restore(r) {
                eprintln!("the state of the restore was not saved: {e}");
            }
        });
    }

    /// One run. None when somebody stopped it.
    fn run_restore(&self, run: &Arc<Run>) -> Option<End> {
        let (q, passphrase, old) = self.restore_with(run, |r| {
            r.result = None;
            (r.kept.request.clone(), r.passphrase.clone(), r.old.clone())
        })?;
        let q = q?;
        let blocked = |why: String| Some(End::State("blocked", why));
        let old = match old {
            Some(old) => old,
            None => {
                let checkpoint = q.checkpoint.as_ref().map(fs::read).transpose();
                let checkpoint = match checkpoint {
                    Ok(c) => c,
                    Err(e) => return blocked(format!("cannot read the checkpoint: {e}")),
                };
                let opened = q.place.open(passphrase, checkpoint.as_deref(), PATIENCE);
                let old: Opened = match opened {
                    Ok(o) => o.into(),
                    Err(Closed::Kit(why)) if why == crate::daemon::KIT_PROTECTED => {
                        return Some(End::State("needsPassphrase", why))
                    }
                    Err(Closed::Kit(why)) => return blocked(why),
                    Err(Closed::Vault(f)) => {
                        let why = reasons(&f).join("; ");
                        if q.began && is_away(&f) {
                            return Some(End::State("waitingForStorage", why));
                        }
                        self.restore_with(run, |r| {
                            r.result = Some(Verdict::of(&outcomes_of(f)));
                        })?;
                        return blocked(why);
                    }
                };
                let old = Arc::new(old);
                self.restore_with(run, |r| {
                    r.holds = holds(&old);
                    r.branches = branches(&old);
                    r.old = Some(old.clone());
                })?;
                old
            }
        };
        let options = q.options();
        let free = q.destination.as_deref().and_then(free_at);
        self.restore_with(run, |r| r.free = free)?;
        if q.check || old.history.unresolved_fork || old.history.branch_unknown {
            let (look, more) = look(&old, &options);
            let mut out = Outcomes {
                items: old.outcomes.items.clone(),
            };
            more.items.into_iter().for_each(|(o, why)| out.add(o, why));
            let fork = old.history.unresolved_fork || old.history.branch_unknown;
            let why = reasons_of(&out);
            self.restore_with(run, |r| {
                r.holds["folders"] = json!(look.folders);
                r.holds["files"] = json!(look.current);
                r.holds["versions"] = json!(look.all.0);
                r.holds["bytes"] = json!(look.all.1);
                r.holds["trashLeft"] = json!(look.trash_left);
                r.done = ((0, 0), look.all);
                r.result = Some(Verdict {
                    trash_left: look.trash_left,
                    ..Verdict::of(&out)
                });
            })?;
            return Some(match fork {
                true => End::State("needsBranch", why),
                false => End::State("checked", String::new()),
            });
        }
        let to = options.output.clone();
        if q.began {
            // Never a second folder in the place of a disk that is away.
            if !to.join(JOURNAL_DIR).is_dir() {
                return blocked(format!(
                    "{} is not there any more, or is another folder. Connect its disk and go on, \
                     or cancel the restore",
                    to.display()
                ));
            }
        } else {
            let made = may_begin(&to, &q.place).and_then(|()| {
                use std::os::unix::fs::DirBuilderExt;
                let mut b = fs::DirBuilder::new();
                let b = b.recursive(true).mode(0o700);
                b.create(to.join(JOURNAL_DIR))
                    .map_err(|e| format!("cannot create {}: {e}", to.display()))
            });
            if let Err(why) = made {
                return blocked(why);
            }
        }
        let kept = self.restore_with(run, |r| {
            if let Some(q) = r.kept.request.as_mut() {
                q.began = true;
            }
            r.set("restoring", "");
            self.keep_restore(r)
        })?;
        if let Err(why) = kept {
            return blocked(why);
        }
        *run.output.lock().expect("output") = Some(options.output.clone());
        let (report, more) = restore_watched(&old, &options, &Watched(run, self));
        if report.stopped || run.stop.load(Ordering::SeqCst) {
            return None;
        }
        let mut out = Outcomes {
            items: old.outcomes.items.clone(),
        };
        more.items.into_iter().for_each(|(o, why)| out.add(o, why));
        Some(End::Outcome(Box::new(Verdict {
            not_restored: report.skipped,
            renamed: report.mapped.len(),
            trash_left: report.trash_left,
            written: run.amounts().0,
            ..Verdict::of(&out)
        })))
    }
}

fn reasons_of(out: &Outcomes) -> String {
    let all: Vec<String> = out.sorted().into_iter().map(|(_, why)| why).collect();
    all.join("; ")
}

fn remove_parts(q: &Request) {
    if let Some(d) = q.destination.as_deref().filter(|_| q.began) {
        restore::remove_parts(d);
    }
}

/// When a revision was signed, by its digest.
fn signed_at(o: &Opened, digest: &drive_archive::Digest) -> Option<u64> {
    let r = o.archive.revisions.get(digest)?;
    Some(r.revision.created_at)
}

fn holds(o: &Opened) -> Value {
    let head = o.history.head();
    json!({ "vault": o.archive.bootstrap.vault_id.hex(), "revision": o.catalog.revision,
            "at": head.and_then(|h| signed_at(o, &h.digest)), "freshness": o.freshness })
}

/// The heads among which a person chooses.
fn branches(o: &Opened) -> Value {
    let all = o.history.branches.iter().filter(|b| !b.abandoned);
    let one = |b: &drive_archive::history::Branch| {
        json!({ "branch": b.head_digest.hex(), "revision": b.head_number,
                "at": signed_at(o, &b.head_digest), "from": b.fork_point })
    };
    let all: Vec<Value> = all.map(one).collect();
    if all.len() > 1 {
        json!(all)
    } else {
        json!([])
    }
}
