//! The keyring of the desktop session unlocks a computer (LockAndUnlock):
//! at the start of the session, never against the lock command, and never
//! instead of the passphrase. It runs a real gnome-keyring on a message bus
//! of its own. Needs DRIVE_TEST_DATABASE_URL and DRIVE_TEST_KEYRING.

mod common;

use std::fs;
use std::path::Path;

use common::desk::{Bus, Keyring};
use common::screen::until;
use common::*;
use serde_json::Value;

fn status(d: &DaemonProc) -> Value {
    d.cli(&["status"]).1
}

fn unlocked(d: &DaemonProc) -> bool {
    status(d)["locked"] == false
}

#[test]
fn the_keyring_unlocks_at_the_start_and_the_lock_command_wins() {
    let Some(program) = Keyring::program() else {
        skip("DRIVE_TEST_KEYRING is not set");
        return;
    };
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bus = Bus::start();
    let at = |name: &str| w.dir.path().join(name);
    let s = |p: &Path| p.display().to_string();
    fs::write(at("token"), w.idp.token("owner")).unwrap();
    fs::write(at("pass"), "a passphrase\n").unwrap();
    let home = at("device");
    let user = at("user");
    fs::create_dir_all(&user).unwrap();
    let start = || {
        let bin = workspace_bin("drive-daemon", "drive");
        let env = [("DBUS_SESSION_BUS_ADDRESS", bus.address.as_str())];
        DaemonProc::spawn_with(&bin, &home, "", &[], &env)
    };
    // Kills and reaps the daemon, as the end of a session does.
    let end = |mut d: DaemonProc| {
        let _ = d.child.kill();
        let _ = d.child.wait();
    };
    // Starts it and waits until it looked at the keyring for the first time.
    let looked = || {
        let looks = || fs::read_to_string(home.join("rounds")).unwrap_or_default();
        let before = looks().matches("keyring").count();
        let d = start();
        until("a look at the keyring", || {
            looks().matches("keyring").count() > before
        });
        d
    };
    let kept = home.join("state/keyring.json");

    // Without a keyring the vault is made all the same, and says so.
    let d = start();
    let (code, made) = d.cli(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&at("token")),
        "--passphrase-file",
        &s(&at("pass")),
        "--kit-out",
        &s(&at("kit")),
        "--keyring",
    ]);
    assert_eq!(code, 0, "{made}");
    let problem = made["keyringProblem"].as_str().unwrap();
    assert!(problem.contains("no keyring"), "{problem}");
    assert!(!kept.exists());

    // Turned on later: the file alone holds no passphrase.
    let ring = Keyring::start(&program, &bus, &user, true);
    assert_eq!(d.cli(&["keyring", "on"]).0, 0);
    assert!(!fs::read_to_string(&kept).unwrap().contains("a passphrase"));
    assert_eq!(status(&d)["keyring"]["on"], true);
    end(d);
    let d = start();
    until("the unlock at the start", || unlocked(&d));
    assert_eq!(d.cli(&["ls", "/"]).0, 0);

    // The lock command holds, also for a daemon that starts again.
    assert_eq!(d.cli(&["lock"]).0, 0);
    d.rounds("turn", 2);
    assert!(!unlocked(&d));
    end(d);
    let d = looked();
    assert!(!unlocked(&d));
    // The person asks for it.
    let (code, r) = d.cli(&["unlock", "--keyring"]);
    assert_eq!(code, 0, "{r}");
    assert!(unlocked(&d));
    end(d);

    // A keyring that is still locked keeps the drive locked, without a
    // prompt, and the passphrase works. Once it opens, the drive does.
    drop(ring);
    let ring = Keyring::start(&program, &bus, &user, false);
    let d = looked();
    assert!(!unlocked(&d));
    until("the state of the keyring", || {
        status(&d)["keyring"]["state"] == "locked"
    });
    drop(ring);
    let _ring = Keyring::start(&program, &bus, &user, true);
    until("the unlock with the keyring", || unlocked(&d));

    // Turned off, only the passphrase is left.
    assert_eq!(d.cli(&["keyring", "off"]).0, 0);
    assert!(!kept.exists());
    end(d);
    let d = looked();
    assert!(!unlocked(&d));
    assert_ne!(d.cli(&["unlock", "--keyring"]).0, 0);
    let (code, r) = d.cli(&["unlock", "--passphrase-file", &s(&at("pass"))]);
    assert_eq!(code, 0, "{r}");
    assert!(unlocked(&d));
    end(d);
}
