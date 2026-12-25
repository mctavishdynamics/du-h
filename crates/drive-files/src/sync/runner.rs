//! Runs one synchronization in a thread of its own: after changes that the
//! file system tells of, when the vault moved on, and now and then in any
//! case, because a watch can miss something.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notify::{Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use super::local::BESIDE;
use super::{Conf, Engine, Halt, Report};
use crate::vault::Vault;

/// The folder rests this long before it is compared.
const CALM: Duration = Duration::from_secs(2);
/// A folder that never rests is compared this often.
const LATEST: Duration = Duration::from_secs(30);
const FULL: Duration = Duration::from_secs(600);
/// Without a watch, and after a stop.
const UNWATCHED: Duration = Duration::from_secs(60);
/// After an error.
const AGAIN: Duration = Duration::from_secs(10);
const TURN: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Approve,
    Keep,
}

#[derive(Default)]
struct Events {
    first: Option<Instant>,
    last: Option<Instant>,
}

struct Shared {
    report: Mutex<Report>,
    /// Tells the owner of the runner that the report changed.
    tell: Box<dyn Fn() + Send + Sync>,
    events: Mutex<Events>,
    /// The answer of the person and the question that it is for.
    answer: Mutex<Option<(Answer, String)>>,
    due: Mutex<bool>,
    wake: Condvar,
    stop: Arc<AtomicBool>,
}

pub struct Runner {
    pub conf: Conf,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Runner {
    /// `tell` is called after each change of the report.
    pub fn start(
        vault: Arc<dyn Vault>,
        conf: Conf,
        dir: &Path,
        trash: Option<PathBuf>,
        tell: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            report: Mutex::new(Report {
                state: "working".into(),
                ..Report::default()
            }),
            tell: Box::new(tell),
            events: Mutex::default(),
            answer: Mutex::default(),
            due: Mutex::new(true),
            wake: Condvar::new(),
            stop: Arc::new(AtomicBool::new(false)),
        });
        let (mine, own, dir) = (shared.clone(), conf.clone(), dir.to_path_buf());
        let thread = std::thread::spawn(move || {
            // Its own list could not be read or written. It begins again by
            // itself; an answer that was not kept is asked for again.
            while let Err(why) = mine.run(&vault, &own, &dir, trash.clone()) {
                mine.say(Report {
                    state: "stopped".into(),
                    reason: Some(why),
                    ..Report::default()
                });
                mine.rest(AGAIN);
                if mine.stopped() {
                    break;
                }
            }
        });
        Self {
            conf,
            shared,
            thread: Some(thread),
        }
    }

    pub fn report(&self) -> Report {
        self.shared.report.lock().expect("report").clone()
    }

    pub fn wake(&self) {
        *self.shared.due.lock().expect("due") = true;
        self.shared.wake.notify_all();
    }

    /// Answers the present question. It is an error when that is another one
    /// by now.
    pub fn answer(&self, what: Answer, question: &str) -> Result<(), String> {
        let now = self.report().question;
        if now.is_none_or(|q| q.id != question) {
            return Err("the question changed meanwhile; look at it again".into());
        }
        *self.shared.answer.lock().expect("answer") = Some((what, question.into()));
        self.wake();
        Ok(())
    }

    /// Ends it after the present step. It waits a little for that; the next
    /// runner of the same folder waits for the rest.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake.notify_all();
        let until = Instant::now() + Duration::from_secs(2);
        if let Some(t) = self.thread.take() {
            while !t.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    fn say(&self, now: Report) {
        let before = std::mem::replace(&mut *self.report.lock().expect("report"), now.clone());
        if before != now {
            (self.tell)();
        }
    }

    /// Waits this long, or until it is woken or ends.
    fn rest(&self, time: Duration) {
        let until = Instant::now() + time;
        let mut due = self.due.lock().expect("due");
        // What was due before the error was tried just now.
        *due = false;
        while !*due && !self.stopped() && Instant::now() < until {
            due = self.wake.wait_timeout(due, TURN).expect("due").0;
        }
        *due = false;
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn run(
        self: &Arc<Self>,
        vault: &Arc<dyn Vault>,
        conf: &Conf,
        dir: &Path,
        trash: Option<PathBuf>,
    ) -> Result<(), String> {
        let lock = File::create(dir.join(format!("sync-{}.lock", conf.id)));
        let lock = lock.map_err(|e| e.to_string())?;
        while lock.try_lock().is_err() {
            if self.stopped() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let mut engine = Engine::open(vault.clone(), conf.clone(), dir, trash, self.stop.clone())?;
        let mut watch = None;
        let mut seen = None;
        let mut next = Instant::now();
        while !self.stopped() {
            if let Some((what, question)) = self.answer.lock().expect("answer").take() {
                let asked = self.report.lock().expect("report").question.clone();
                if asked.is_some_and(|q| q.id == question) {
                    match what {
                        Answer::Approve => engine.approve()?,
                        Answer::Keep => engine.keep()?,
                    };
                    next = Instant::now();
                }
            }
            let head = vault.session().ok().map(|s| s.head().0);
            if next <= Instant::now() || self.calm() || (head.is_some() && head != seen) {
                *self.events.lock().expect("events") = Events::default();
                // First the watch and then the look, so that nothing falls
                // between them.
                if watch.is_none() {
                    watch = self.watch(&conf.root);
                }
                let end = engine.run();
                self.say(engine.report.clone());
                seen = vault.session().ok().map(|s| s.head().0);
                next = Instant::now()
                    + match &end {
                        Ok(true) | Err(Halt::Later(_)) => CALM,
                        Ok(false) if watch.is_some() => FULL,
                        Ok(false) => UNWATCHED,
                        Err(_) => {
                            // The folder may be another one when it is back.
                            watch = None;
                            AGAIN
                        }
                    };
            }
            let mut due = self.due.lock().expect("due");
            if !*due && !self.stopped() {
                due = self.wake.wait_timeout(due, TURN).expect("due").0;
            }
            if std::mem::take(&mut *due) {
                next = Instant::now();
            }
        }
        Ok(())
    }

    /// Whether something changed and the folder rests again.
    fn calm(&self) -> bool {
        let e = self.events.lock().expect("events");
        e.last.is_some_and(|t| t.elapsed() >= CALM)
            || e.first.is_some_and(|t| t.elapsed() >= LATEST)
    }

    fn watch(self: &Arc<Self>, root: &Path) -> Option<RecommendedWatcher> {
        let mine = self.clone();
        let beside = root.join(BESIDE);
        let tell = move |e: notify::Result<notify::Event>| {
            let ours = e.is_ok_and(|e| {
                matches!(e.kind, EventKind::Access(_))
                    || (!e.paths.is_empty() && e.paths.iter().all(|p| p.starts_with(&beside)))
            });
            if !ours {
                let now = Instant::now();
                let mut e = mine.events.lock().expect("events");
                e.first.get_or_insert(now);
                e.last = Some(now);
            }
        };
        let conf = Config::default().with_follow_symlinks(false);
        let mut w = RecommendedWatcher::new(tell, conf).ok()?;
        w.watch(root, RecursiveMode::Recursive).ok()?;
        Some(w)
    }
}
