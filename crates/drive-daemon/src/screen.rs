//! The screen lock of the desktop session (LockAndUnlock). When the owner
//! turned it on, the vault locks with the screen. Each system tells of it in
//! its own way, and Linux in two, of which one is enough. After the screen opens again, the keyring may unlock the vault
//! as at the start of a session, unless the person locked it by hand.

use std::fs;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::daemon::Daemon;
use crate::paths::write_private;

/// What tells of the screen: `COUNT` sources, each with a number.
#[cfg(target_os = "linux")]
#[path = "screen/linux.rs"]
mod source;
#[cfg(target_os = "macos")]
#[path = "screen/macos.rs"]
mod source;
#[cfg(windows)]
#[path = "screen/windows.rs"]
mod source;

/// A service that does not answer never holds this up.
const PATIENCE: Duration = Duration::from_secs(3);
/// What the file of a lock says about who asked for it. The lock command
/// leaves it empty.
const BY_SCREEN: &[u8] = b"screen";
/// The session was asked to lock, and nothing told that its screen did.
/// Then nothing tells of its end either.
const ON_REQUEST: &[u8] = b"request";

/// What the sources told last.
#[derive(Default)]
struct Seen {
    /// Counts how often the option was turned on or off.
    turn: u64,
    /// Whether the screen is locked, by source; None when nobody there tells.
    locked: [Option<bool>; source::COUNT],
    /// Each source was asked once in this turn.
    asked: [bool; source::COUNT],
    open: Vec<source::Open>,
}

impl Seen {
    fn screen(&self) -> Option<bool> {
        let known = self.locked.iter().flatten();
        known.copied().reduce(|a, b| a || b)
    }
}

#[derive(Default)]
pub(crate) struct Screen {
    seen: Mutex<Seen>,
    news: Condvar,
}

impl Daemon {
    fn with_screen(&self) -> bool {
        self.paths.screen_lock().exists()
    }

    /// Lets the vault lock with the screen, or stops that. A session that
    /// does not tell of its screen is refused, so that nobody relies on it.
    pub fn set_screen_lock(self: &Arc<Self>, on: bool) -> Result<Value, String> {
        let file = self.paths.screen_lock();
        if !on {
            match fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("{}: {e}", file.display()));
                }
                _ => self.leave_screen(),
            }
        } else if !self.with_screen() {
            self.watch_screen();
            if self.first_look().is_none() {
                self.leave_screen();
                return Err(
                    "this session does not tell when its screen locks, so the vault cannot lock \
                     with it"
                        .into(),
                );
            }
            if let Err(e) = write_private(&file, b"") {
                self.leave_screen();
                return Err(e);
            }
            // It can have locked while nothing was written yet.
            if self.screen.seen.lock().expect("screen").screen() == Some(true) {
                self.screen_locked(BY_SCREEN);
            }
        }
        Ok(json!({ "screenLock": on }))
    }

    /// What the settings show: `none` when nothing tells of the screen, and
    /// the option can do nothing.
    pub(crate) fn screen_status(&self) -> Value {
        let on = self.with_screen();
        let state = match self.screen.seen.lock().expect("screen").screen() {
            _ if !on => Value::Null,
            Some(true) => json!("locked"),
            Some(false) => json!("open"),
            None => json!("none"),
        };
        json!({ "on": on, "state": state })
    }

    /// Follows the screen from the start of the daemon, when the option is
    /// on, and waits for what it is now, before the keyring unlocks.
    pub fn follow_screen(self: &Arc<Self>) {
        if self.with_screen() {
            self.watch_screen();
            self.first_look();
        }
    }

    /// Whether the screen is locked now, when the vault locks with it.
    pub(crate) fn behind_screen(&self) -> bool {
        self.with_screen() && self.screen.seen.lock().expect("screen").screen() == Some(true)
    }

    fn watch_screen(self: &Arc<Self>) {
        self.leave_screen();
        let turn = self.screen.seen.lock().expect("screen").turn;
        source::watch(self, turn);
    }

    /// Whether a source knows of the screen.
    #[cfg(target_os = "linux")]
    fn was_told(&self, source: usize) -> bool {
        self.screen.seen.lock().expect("screen").locked[source].is_some()
    }

    /// Keeps what a source has open until the option is turned off. False
    /// when that happened already.
    fn keep_open(&self, turn: u64, open: source::Open) -> bool {
        let mut s = self.screen.seen.lock().expect("screen");
        if s.turn != turn {
            return false;
        }
        s.open.retain(source::is_open);
        s.open.push(open);
        true
    }

    fn leave_screen(&self) {
        let open = {
            let mut s = self.screen.seen.lock().expect("screen");
            let turn = s.turn + 1;
            std::mem::replace(
                &mut *s,
                Seen {
                    turn,
                    ..Seen::default()
                },
            )
            .open
        };
        open.into_iter().for_each(source::close);
    }

    /// Waits until each source was asked once, or one said that the screen is
    /// locked.
    fn first_look(&self) -> Option<bool> {
        let until = Instant::now() + 2 * PATIENCE;
        let mut s = self.screen.seen.lock().expect("screen");
        while s.asked != [true; source::COUNT] && s.screen() != Some(true) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            s = self.screen.news.wait_timeout(s, left).expect("screen").0;
        }
        s.screen()
    }

    /// Takes down what a source tells and acts on a change. False when the
    /// option was turned off or on again since.
    fn note_screen(self: &Arc<Self>, source: usize, turn: u64, now: Option<bool>) -> bool {
        let (before, after, all) = {
            let mut s = self.screen.seen.lock().expect("screen");
            if s.turn != turn {
                return false;
            }
            let before = s.screen();
            s.locked[source] = now;
            s.asked[source] = true;
            (before, s.screen(), s.asked == [true; source::COUNT])
        };
        match after {
            Some(true) if before != after => self.screen_locked(BY_SCREEN),
            // Not before the other source was asked as well.
            Some(false) if all => self.screen_open(before == Some(true)),
            _ => {}
        }
        self.screen.news.notify_all();
        true
    }

    /// Locks like the lock command, and remembers that the screen did it. A
    /// lock by hand stays one.
    fn screen_locked(&self, by: &[u8]) {
        if !self.with_screen() || !(self.paths.keystore().exists() || self.has_ring()) {
            return;
        }
        match fs::read(self.paths.held()) {
            Ok(held) if held.is_empty() => return,
            Ok(held) if held == BY_SCREEN && by == ON_REQUEST => return,
            _ => {}
        }
        if let Err(e) = self.lock_all_as(by) {
            eprintln!("the vault did not lock with the screen: {e}");
        }
    }

    /// The screen is open. The keyring may unlock again what the screen
    /// locked, and nothing that the person locked.
    fn screen_open(self: &Arc<Self>, was_locked: bool) {
        let held = fs::read(self.paths.held()).unwrap_or_default();
        if held == BY_SCREEN || (held == ON_REQUEST && was_locked) {
            let _ = fs::remove_file(self.paths.held());
            let me = self.clone();
            std::thread::spawn(move || me.follow_keyring());
        }
    }
}
