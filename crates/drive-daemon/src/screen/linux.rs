//! The screen of a Linux session. The login manager tells of it on the
//! system bus and the screen saver on the session bus; one of them is enough.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use zbus::message::Type;
use zbus::proxy::MethodFlags;
use zbus::{
    connection, Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Proxy,
};
use zruntime::block_on;

use super::{BY_SCREEN, ON_REQUEST, PATIENCE};
use crate::daemon::Daemon;

pub const COUNT: usize = 2;
pub type Open = Connection;

pub fn close(bus: Connection) {
    let _ = block_on(bus.close());
}

pub fn is_open(bus: &Connection) -> bool {
    !bus.is_closed()
}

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
/// After a bus was lost.
const AGAIN: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum Bus {
    System = 0,
    Session = 1,
}

pub fn watch(daemon: &Arc<Daemon>, turn: u64) {
    for bus in [Bus::System, Bus::Session] {
        let me = daemon.clone();
        std::thread::spawn(move || loop {
            if let Err(e) = block_on(follow_bus(&me, bus, turn)) {
                // A computer without this bus is nothing to tell about.
                if me.with_screen() && me.was_told(bus as usize) {
                    eprintln!("nothing tells of the screen lock any more: {e}");
                }
            }
            if !me.note_screen(bus as usize, turn, None) {
                return;
            }
            std::thread::sleep(AGAIN);
        });
    }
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
    let user: OwnedObjectPath = p.call("GetUser", &my_uid()).await?;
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

async fn follow_bus(daemon: &Arc<Daemon>, which: Bus, turn: u64) -> zbus::Result<()> {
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
    if !daemon.keep_open(turn, bus.clone()) {
        return Ok(());
    }
    if !daemon.note_screen(which as usize, turn, look(&bus, which).await) {
        return Ok(());
    }
    while let Some(signal) = signals.next().await {
        let told = told(&bus, which, &signal?).await;
        match told {
            Told::Nothing => continue,
            Told::Look | Told::Opening => {}
            // At once: the look after it says how it stands.
            Told::Locked => daemon.screen_locked(BY_SCREEN),
            Told::Asked => daemon.screen_locked(ON_REQUEST),
        }
        if !daemon.note_screen(which as usize, turn, look(&bus, which).await) {
            break;
        }
        let open = || daemon.screen.seen.lock().expect("screen").screen() == Some(false);
        if matches!(told, Told::Opening) && open() {
            daemon.screen_open(true);
        }
    }
    Ok(())
}

fn my_uid() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}
