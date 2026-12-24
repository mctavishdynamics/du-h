//! The vault locks with the screen when the owner wants it (LockAndUnlock):
//! by the login manager and by the screen saver, each a fake on a message bus
//! of the test. The keyring never undoes a lock behind the screen, and never
//! a lock by hand. Needs DRIVE_TEST_DATABASE_URL, and DRIVE_TEST_KEYRING for
//! the keyring; see `common`.

mod common;

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use common::desk::{Bus, Keyring};
use common::*;
use zbus::blocking::{connection::Builder, Connection};
use zbus::zvariant::OwnedObjectPath;

const SESSION: &str = "/org/freedesktop/login1/session/_32";
const USER: &str = "/org/freedesktop/login1/user/me";

fn path(p: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(p).unwrap()
}

struct Manager;

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Manager {
    fn get_user(&self, _uid: u32) -> OwnedObjectPath {
        path(USER)
    }
}

struct User;

#[zbus::interface(name = "org.freedesktop.login1.User")]
impl User {
    #[zbus(property)]
    fn display(&self) -> (String, OwnedObjectPath) {
        ("2".into(), path(SESSION))
    }
}

struct Session(Arc<AtomicBool>);

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Session {
    #[zbus(property)]
    fn locked_hint(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

struct Saver(Arc<AtomicBool>);

#[zbus::interface(name = "org.freedesktop.ScreenSaver")]
impl Saver {
    fn get_active(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// The login manager of the system bus.
struct Login {
    bus: Connection,
    hint: Arc<AtomicBool>,
}

impl Login {
    fn start(bus: &Bus) -> Self {
        let hint = Arc::new(AtomicBool::new(false));
        let bus = Builder::address(bus.address.as_str())
            .unwrap()
            .serve_at("/org/freedesktop/login1", Manager)
            .unwrap()
            .serve_at(USER, User)
            .unwrap()
            .serve_at(SESSION, Session(hint.clone()))
            .unwrap()
            .name("org.freedesktop.login1")
            .unwrap()
            .build()
            .unwrap();
        Self { bus, hint }
    }

    /// `Lock` or `Unlock` for a session.
    fn ask(&self, session: &str, what: &str) {
        let interface = "org.freedesktop.login1.Session";
        self.bus
            .emit_signal(None::<&str>, session, interface, what, &())
            .unwrap();
    }

    fn hint(&self, locked: bool) {
        self.hint.store(locked, Ordering::SeqCst);
        let at = self.bus.object_server();
        let session = at.interface::<_, Session>(SESSION).unwrap();
        let changed = session.get();
        zbus::block_on(changed.locked_hint_changed(session.signal_emitter())).unwrap();
    }
}

/// The screen saver of the session bus.
struct Screen {
    bus: Connection,
    active: Arc<AtomicBool>,
}

impl Screen {
    fn start(bus: &Bus) -> Self {
        let active = Arc::new(AtomicBool::new(false));
        let bus = Builder::address(bus.address.as_str())
            .unwrap()
            .serve_at("/org/freedesktop/ScreenSaver", Saver(active.clone()))
            .unwrap()
            .name("org.freedesktop.ScreenSaver")
            .unwrap()
            .build()
            .unwrap();
        Self { bus, active }
    }

    fn set(&self, locked: bool) {
        self.active.store(locked, Ordering::SeqCst);
        let name = "org.freedesktop.ScreenSaver";
        self.bus
            .emit_signal(
                None::<&str>,
                "/org/freedesktop/ScreenSaver",
                name,
                "ActiveChanged",
                &locked,
            )
            .unwrap();
    }
}

fn locked(d: &Desk) -> bool {
    d.ok(&["status"])["locked"] == true
}

/// Kills the daemon and starts it on the same buses.
fn restart(d: &mut Desk, env: &[(&str, &str)]) {
    let _ = d.d.child.kill();
    let _ = d.d.child.wait();
    let bin = workspace_bin("drive-daemon", "drive");
    d.d = DaemonProc::spawn_with(&bin, &d.d.home.clone(), "", &[], env);
}

fn state(d: &Desk) -> String {
    let s = d.ok(&["status"]);
    s["screenLock"]["state"].as_str().unwrap_or("").to_string()
}

#[test]
fn the_vault_locks_with_the_screen_only_when_the_owner_wants_it() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (system, session) = (Bus::start(), Bus::start());
    let env = [
        ("DBUS_SYSTEM_BUS_ADDRESS", system.address.as_str()),
        ("DBUS_SESSION_BUS_ADDRESS", session.address.as_str()),
    ];
    let mut d = Desk::with(&w, &env);
    // Nobody tells of the screen: the option is refused, not pretended.
    let why = d.refused(&["screen-lock", "on"]);
    assert!(why.contains("does not tell"), "{why}");
    assert_eq!(d.ok(&["status"])["screenLock"]["on"], false);

    // Off is the default: a locked screen changes nothing.
    let login = Login::start(&system);
    let saver = Screen::start(&session);
    login.ask(SESSION, "Lock");
    saver.set(true);
    d.d.rounds("turn", 2);
    assert!(!locked(&d));
    saver.set(false);
    d.ok(&["screen-lock", "on"]);
    until("the open screen", || state(&d) == "open");
    assert!(!locked(&d));

    // The request to lock counts for this session, and for no other.
    login.ask("/org/freedesktop/login1/session/_39", "Lock");
    d.d.rounds("turn", 2);
    assert!(!locked(&d));
    // A transfer waits as for every lock, and goes on after the unlock.
    d.ok(&["pause"]);
    let file = d.file("one.bin", &sample(200_000, "MARKER-screen"));
    let job = d.ok(&["upload", &file, "/"])["job"].as_i64().unwrap();
    d.ok(&["resume"]);
    login.ask(SESSION, "Lock");
    until("the lock by the login manager", || locked(&d));
    assert!(d.refused(&["ls", "/"]).contains("locked"));
    d.unlock();
    d.wait(job, "complete");

    // The hint of the login manager, and the screen saver, each alone.
    login.hint(true);
    until("the lock by the hint", || locked(&d));
    assert_eq!(state(&d), "locked");
    // The person can still type the passphrase, and stays in.
    d.unlock();
    login.hint(false);
    until("the open screen", || state(&d) == "open");
    assert!(!locked(&d));
    saver.set(true);
    until("the lock by the saver", || locked(&d));
    // One that is open does not open the other.
    login.hint(false);
    d.d.rounds("turn", 2);
    assert_eq!(state(&d), "locked");
    // Without a keyring the open screen unlocks nothing.
    saver.set(false);
    until("the open screen", || state(&d) == "open");
    d.d.rounds("turn", 2);
    assert!(locked(&d));

    // It outlives the daemon, which finds a screen that locked meanwhile.
    d.unlock();
    restart(&mut d, &env);
    d.unlock();
    login.hint(true);
    until("the lock after a new start", || locked(&d));
    login.hint(false);
    d.unlock();
    // A shared folder locks with the own vault, and opens with it.
    let folder = d.ok(&[
        "share",
        "create",
        "Plans",
        "--passphrase-file",
        &d.at("pass"),
    ]);
    let folder = folder["vault"].as_str().unwrap().to_string();
    let inside = |d: &Desk| d.d.cli(&["--in", &folder, "ls", "/"]).0 == 0;
    until("the shared folder", || inside(&d));
    login.hint(true);
    until("the lock of both", || locked(&d) && !inside(&d));
    login.hint(false);
    d.unlock();
    until("the shared folder again", || inside(&d));
    // Both that told are gone: the status says so.
    drop((login, saver));
    drop(system);
    drop(session);
    until("the warning", || state(&d) == "none");
    d.ok(&["screen-lock", "off"]);
    assert_eq!(d.ok(&["status"])["screenLock"]["on"], false);
}

/// What a lock ends also ends with the screen: the folder of the mount goes
/// away, also for a file that is open, and the synchronization stands still.
#[test]
fn the_mount_and_the_synchronization_end_with_the_screen() {
    if !std::path::Path::new("/dev/fuse").exists() {
        return skip("this machine has no FUSE");
    }
    let Some(w) = World::new() else {
        return skip("DRIVE_TEST_DATABASE_URL is not set");
    };
    let system = Bus::start();
    let env = [
        ("DBUS_SYSTEM_BUS_ADDRESS", system.address.as_str()),
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nowhere"),
        ("DRIVE_TEST_SYNC_REST_MS", "300"),
    ];
    let d = Desk::with(&w, &env);
    let login = Login::start(&system);
    d.ok(&["screen-lock", "on"]);
    until("the open screen", || state(&d) == "open");
    let dir = d.dir.join("Vault");
    d.ok(&["mount", &d.at("Vault")]);
    let papers = d.folder("Papers");
    let first = std::path::Path::new(&papers).join("a.txt");
    fs::write(&first, "MARKER-a").unwrap();
    d.ok(&["sync", "add", &papers, "/Papers"]);
    let sync = || d.ok(&["sync", "list"])["syncs"][0].clone();
    until("the synchronization", || sync()["state"] == "synced");
    let seen = dir.join("Papers/a.txt");
    until("the file in the mount", || seen.exists());
    let mut open = fs::File::open(&seen).unwrap();

    login.ask(SESSION, "Lock");
    until("the lock", || locked(&d));
    until("the end of the mount", || {
        !drive_files::helper::is_ours(&dir)
    });
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    assert!(std::io::Read::read(&mut open, &mut [0; 8]).is_err());
    assert_eq!(sync()["state"], "locked");
    // The files of the synchronized folder are the person's own and stay.
    assert_eq!(fs::read(&first).unwrap(), b"MARKER-a");
    d.unlock();
    until("the mount again", || seen.exists());
    until("the synchronization again", || sync()["state"] == "synced");
}

#[test]
fn the_keyring_waits_for_the_screen_and_never_undoes_a_lock_by_hand() {
    let Some(program) = Keyring::program() else {
        skip("DRIVE_TEST_KEYRING is not set");
        return;
    };
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (system, session) = (Bus::start(), Bus::start());
    let user = w.dir.path().join("user");
    fs::create_dir_all(&user).unwrap();
    let _ring = Keyring::start(&program, &session, &user, true);
    let login = Login::start(&system);
    let env = [
        ("DBUS_SYSTEM_BUS_ADDRESS", system.address.as_str()),
        ("DBUS_SESSION_BUS_ADDRESS", session.address.as_str()),
    ];
    let mut d = Desk::with(&w, &env);
    d.ok(&["keyring", "on"]);
    d.ok(&["screen-lock", "on"]);

    login.hint(true);
    until("the lock", || locked(&d));
    // The keyring is open, and still nothing unlocks behind the screen,
    // not even on request, and not by a daemon that starts again.
    let why = d.refused(&["unlock", "--keyring"]);
    assert!(why.contains("screen is locked"), "{why}");
    restart(&mut d, &env);
    until("the screen", || state(&d) == "locked");
    d.d.rounds("turn", 2);
    assert!(locked(&d));
    login.hint(false);
    until("the unlock with the screen", || !locked(&d));

    // A daemon that starts behind the locked screen stays locked, also when
    // the vault was open before.
    login.hint.store(true, Ordering::SeqCst);
    restart(&mut d, &env);
    until("the screen", || state(&d) == "locked");
    d.d.rounds("turn", 2);
    assert!(locked(&d));
    login.hint(false);
    until("the unlock with the screen", || !locked(&d));

    // By hand is by hand, whatever the screen does.
    d.ok(&["lock"]);
    login.hint(true);
    until("the screen", || state(&d) == "locked");
    login.hint(false);
    until("the open screen", || state(&d) == "open");
    d.d.rounds("turn", 3);
    assert!(locked(&d));
    // Also when the hand came after the screen.
    d.ok(&["unlock", "--keyring"]);
    login.hint(true);
    until("the lock", || locked(&d));
    d.ok(&["lock"]);
    login.hint(false);
    until("the open screen", || state(&d) == "open");
    d.d.rounds("turn", 3);
    assert!(locked(&d));

    // A request that no screen confirms ends with the request to unlock.
    d.ok(&["unlock", "--keyring"]);
    login.ask(SESSION, "Lock");
    until("the lock", || locked(&d));
    d.d.rounds("turn", 3);
    assert!(locked(&d));
    login.ask(SESSION, "Unlock");
    until("the unlock", || !locked(&d));
}
