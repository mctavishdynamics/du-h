//! The screen lock of the desktop session (LockAndUnlock). When the owner
//! turned it on, the vault locks with the screen. The login manager tells of
//! it on the system bus and the screen saver on the session bus; one of them
//! is enough. After the screen opens again, the keyring may unlock the vault
//! as at the start of a session, unless the person locked it by hand.

use std::fs;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{json, Value};
use zbus::message::Type;
use zbus::proxy::MethodFlags;
use zbus::{
    connection, Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Proxy,
};
use zruntime::block_on;

use crate::daemon::Daemon;
use crate::paths::write_private;

const LOGIN: &str = "org.freedesktop.login1";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// The savers that tell whether they are active, and where they are.
const SAVERS: &[(&str, &str)] = &[
    (
        "org.freedesktop.ScreenSaver",
        "/org/freedesktop/ScreenSaver",
    ),
    ("org.freedesktop.ScreenSaver", "/ScreenSaver"),
    ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
    ("org.cinnamon.ScreenSaver", "/org/cinnamon/ScreenSaver"),
    ("org.mate.ScreenSaver", "/org/mate/ScreenSaver"),
];
/// A service that does not answer never holds this up.
const PATIENCE: Duration = Duration::from_secs(3);
/// After a bus was lost.
const AGAIN: Duration = Duration::from_secs(5);

/// What the file of a lock says about who asked for it. The lock command
/// leaves it empty.
const BY_SCREEN: &[u8] = b"screen";
/// The session was asked to lock, and nothing told that its screen did.
/// Then nothing tells of its end either.
const ON_REQUEST: &[u8] = b"request";

#[derive(Clone, Copy)]
enum Bus {
    System = 0,
    Session = 1,
}

/// What the buses told last.
#[derive(Default)]
struct Seen {
    /// Counts how often the option was turned on or off.
    turn: u64,
    /// Whether the screen is locked, by bus; None when nobody there tells.
    locked: [Option<bool>; 2],
    /// Each bus was asked once in this turn.
    asked: [bool; 2],
    open: Vec<Connection>,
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

async fn property(
    bus: &Connection,
    path: &str,
    interface: &str,
    name: &str,
) -> zbus::Result<OwnedVariant> {
    let p = Proxy::new(bus, LOGIN, path, PROPERTIES).await?;
    p.call("Get", &(interface, name)).await
}

/// The graphical session of this user.
async fn display(bus: &Connection) -> zbus::Result<OwnedObjectPath> {
    let manager = "org.freedesktop.login1.Manager";
    let p = Proxy::new(bus, LOGIN, "/org/freedesktop/login1", manager).await?;
    let user: OwnedObjectPath = p.call("GetUser", &crate::ipc::my_uid()).await?;
    let user = user.as_str();
    let v = property(bus, user, "org.freedesktop.login1.User", "Display").await?;
    let (id, path) = <(String, OwnedObjectPath)>::try_from(v)?;
    if id.is_empty() {
        return Err(zbus::Error::Failure("no graphical session".into()));
    }
    Ok(path)
}

/// Whether the screen is locked, as this bus tells it.
async fn look(bus: &Connection, which: Bus) -> Option<bool> {
    match which {
        Bus::System => {
            let session = display(bus).await.ok()?;
            let interface = "org.freedesktop.login1.Session";
            let v = property(bus, session.as_str(), interface, "LockedHint").await;
            bool::try_from(v.ok()?).ok()
        }
        Bus::Session => {
            let mut known = None;
            for (name, path) in SAVERS {
                let Ok(p) = Proxy::new(bus, *name, *path, *name).await else {
                    continue;
                };
                // A saver that does not run is not started for this.
                let flags = MethodFlags::NO_AUTO_START;
                let active: zbus::Result<Option<bool>> =
                    p.call_with_flags("GetActive", flags, &()).await;
                if let Ok(Some(active)) = active {
                    known = Some(known.unwrap_or(false) | active);
                }
            }
            known
        }
    }
}

/// What a signal says by itself.
enum Told {
    Locked,
    /// Somebody asked the session to lock.
    Asked,
    /// Somebody asked it to unlock.
    Opening,
    /// Something changed; a look tells what.
    Look,
    Nothing,
}

async fn told(bus: &Connection, which: Bus, m: &zbus::Message) -> Told {
    let header = m.header();
    let member = header.member().map(|m| m.as_str()).unwrap_or("");
    let interface = header.interface().map(|i| i.as_str()).unwrap_or("");
    match which {
        Bus::Session if SAVERS.iter().any(|(name, _)| *name == interface) => {
            match m.body().deserialize::<bool>() {
                Ok(true) => Told::Locked,
                _ => Told::Look,
            }
        }
        Bus::Session => Told::Nothing,
        Bus::System if member == "Lock" || member == "Unlock" => {
            let mine = display(bus).await.ok();
            let of = header.path().map(|p| p.as_str());
            match mine.as_ref().map(|p| p.as_str()) == of && of.is_some() {
                true if member == "Lock" => Told::Asked,
                true => Told::Opening,
                false => Told::Nothing,
            }
        }
        Bus::System => Told::Look,
    }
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
        for bus in [Bus::System, Bus::Session] {
            let me = self.clone();
            std::thread::spawn(move || loop {
                if let Err(e) = block_on(me.follow_bus(bus, turn)) {
                    // A computer without this bus is nothing to tell about.
                    if me.with_screen() && me.was_told(bus) {
                        eprintln!("nothing tells of the screen lock any more: {e}");
                    }
                }
                if !me.note_screen(bus, turn, None) {
                    return;
                }
                std::thread::sleep(AGAIN);
            });
        }
    }

    fn was_told(&self, bus: Bus) -> bool {
        self.screen.seen.lock().expect("screen").locked[bus as usize].is_some()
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
        for bus in open {
            let _ = block_on(bus.close());
        }
    }

    /// Waits until each bus was asked once, or one said that the screen is
    /// locked.
    fn first_look(&self) -> Option<bool> {
        let until = Instant::now() + 2 * PATIENCE;
        let mut s = self.screen.seen.lock().expect("screen");
        while s.asked != [true; 2] && s.screen() != Some(true) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            s = self.screen.news.wait_timeout(s, left).expect("screen").0;
        }
        s.screen()
    }

    async fn follow_bus(self: &Arc<Self>, which: Bus, turn: u64) -> zbus::Result<()> {
        let builder = match which {
            Bus::System => connection::Builder::system(),
            Bus::Session => connection::Builder::session(),
        };
        let bus = builder.method_timeout(PATIENCE).build().await?;
        let rule = MatchRule::builder().msg_type(Type::Signal);
        let rule = match which {
            Bus::System => rule.sender(LOGIN),
            Bus::Session => rule.member("ActiveChanged"),
        };
        // Before the first look, so that nothing is missed in between.
        let mut signals = MessageStream::for_match_rule(rule.build()?, &bus, None).await?;
        {
            let mut s = self.screen.seen.lock().expect("screen");
            if s.turn != turn {
                return Ok(());
            }
            s.open.retain(|b| !b.is_closed());
            s.open.push(bus.clone());
        }
        if !self.note_screen(which, turn, look(&bus, which).await) {
            return Ok(());
        }
        while let Some(signal) = signals.next().await {
            let told = told(&bus, which, &signal?).await;
            match told {
                Told::Nothing => continue,
                Told::Look | Told::Opening => {}
                // At once: the look after it says how it stands.
                Told::Locked => self.screen_locked(BY_SCREEN),
                Told::Asked => self.screen_locked(ON_REQUEST),
            }
            if !self.note_screen(which, turn, look(&bus, which).await) {
                break;
            }
            let open = || self.screen.seen.lock().expect("screen").screen() == Some(false);
            if matches!(told, Told::Opening) && open() {
                self.screen_open(true);
            }
        }
        Ok(())
    }

    /// Takes down what a bus tells and acts on a change. False when the
    /// option was turned off or on again since.
    fn note_screen(self: &Arc<Self>, bus: Bus, turn: u64, now: Option<bool>) -> bool {
        let (before, after, all) = {
            let mut s = self.screen.seen.lock().expect("screen");
            if s.turn != turn {
                return false;
            }
            let before = s.screen();
            s.locked[bus as usize] = now;
            s.asked[bus as usize] = true;
            (before, s.screen(), s.asked == [true; 2])
        };
        match after {
            Some(true) if before != after => self.screen_locked(BY_SCREEN),
            // Not before the other bus was asked as well.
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
