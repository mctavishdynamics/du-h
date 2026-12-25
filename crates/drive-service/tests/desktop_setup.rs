//! A new computer from an empty home to its first files, only through the
//! desktop window: it starts the daemon, signs in with the browser, saves
//! and proves the kit through the file dialogs, uploads and downloads
//! through them and by dropping files, and a second computer joins. Needs
//! what `desktop_app` needs, and dbus-daemon.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::desk::{drop_files, Bus, Keyring, Portal};
use common::screen::{until, Screen};
use common::*;
use serde_json::Value;

struct Computer {
    home: PathBuf,
    drive: PathBuf,
    v: Screen,
}

impl Computer {
    /// A session with nothing set up: `drive` is on the path and notes its
    /// process, and the browser follows a sign-in at once.
    fn new(w: &World, name: &str, bin: &str, tool: &str, bus: &Bus) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let home = w.dir.path().join(name);
        let path = home.join("bin");
        fs::create_dir_all(&path).unwrap();
        let drive = workspace_bin("drive-daemon", "drive");
        for (tool, text) in [
            (
                "drive",
                format!(
                    "echo $$ > {}/pid; exec {} \"$@\"",
                    home.display(),
                    drive.display()
                ),
            ),
            (
                "xdg-open",
                format!(
                    "echo \"$1\" >> {0}/opened; case \"$1\" in /*) cp \"$1\" {0}/shown;; *) exec curl -sfL -o /dev/null \"$1\";; esac",
                    home.display()
                ),
            ),
        ] {
            let p = path.join(tool);
            fs::write(&p, format!("#!/bin/sh\n{text}\n")).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let paths = format!("{}:/usr/bin:/bin", path.display());
        let user = home.display().to_string();
        let rounds = home.join("rounds").display().to_string();
        let v = Screen::open_with(
            bin,
            tool,
            &home,
            &[
                ("PATH", &paths),
                ("HOME", &user),
                ("DBUS_SESSION_BUS_ADDRESS", &bus.address),
                ("DRIVE_TEST_KDF_LOG_N", "10"),
                ("DRIVE_SEGMENT_BYTES", "1048576"),
                ("DRIVE_BACKOFF_MS", "50"),
                ("DRIVE_TEST_ROUNDS", &rounds),
            ],
        );
        Self { home, drive, v }
    }

    fn cli(&self, args: &[&str]) -> Value {
        let out = Command::new(&self.drive)
            .arg("--json")
            .args(args)
            .env("DRIVE_HOME", &self.home)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str(text.lines().last().unwrap_or("null")).unwrap_or(Value::Null)
    }

    fn names(&self, path: &str) -> Vec<String> {
        self.cli(&["ls", path])["entries"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|e| e["name"].as_str().unwrap().into())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Starts the daemon with its button, as `drive` on the path.
    fn begin(&self) {
        // The window first looks whether one runs; until then there is no
        // button that Tab could reach.
        self.v.wait_for("start");
        self.v.keys(&["Tab", "Return"]);
        until("the daemon", || self.cli(&["status"])["protocol"] == 1);
        self.v.wait_for("sign-in");
    }

    /// From the start to the sent form of creating or joining. Enter alone
    /// takes the way that fits the account.
    fn fill(&self, service: &str, passphrase: &str, kit: Option<&str>) {
        let v = &self.v;
        v.picture("20-no-daemon");
        self.begin();
        v.picture("21-sign-in");
        // The address has the focus; Enter there signs in.
        v.write(service);
        v.keys(&["Return"]);
        until("the sign-in", || {
            self.cli(&["status"])["account"]["signedIn"] == true
        });
        v.wait_for("join");
        // The service says how many vaults the account has.
        v.wait_for(if kit.is_some() {
            "Create your first one here"
        } else {
            "Your account has a vault already"
        });
        v.picture(if kit.is_some() {
            "21-choose-create"
        } else {
            "21-choose-join"
        });
        v.keys(&["Return"]);
        v.wait_for("Unlock passphrase");
        if kit.is_some() {
            // The smallest window: the form scrolls to its button.
            v.resize(560, 400);
            v.picture("21-small-top");
            v.wheel(280, 200, 15);
            v.picture("21-small-end");
            v.resize(1180, 760);
        }
        // The names are filled in already.
        v.press("Unlock passphrase");
        v.write(passphrase);
        v.keys(&["Return"]);
        v.write(passphrase);
        if let Some(words) = kit {
            v.press("protect");
            v.write(words);
            v.keys(&["Return"]);
            v.write(words);
            // Nothing is made without the consent below the fields.
            v.keys(&["Return"]);
            v.reach("error");
            v.reach("agree");
            v.press("agree");
            v.picture("22-form");
            v.reach("go");
            v.press("go");
            return;
        }
        v.picture("22-form");
        v.keys(&["Return"]);
    }

    fn pid(&self) -> String {
        fs::read_to_string(self.home.join("pid"))
            .unwrap()
            .trim()
            .into()
    }

    fn signal(&self, name: &str) {
        let st = Command::new("kill").args([name, &self.pid()]).status();
        assert!(st.unwrap().success());
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        // The daemon outlives its window; this one is the test's own.
        if let Ok(pid) = fs::read_to_string(self.home.join("pid")) {
            let _ = Command::new("kill").arg(pid.trim()).status();
        }
    }
}

#[test]
fn a_new_computer_sets_up_and_moves_files_through_the_window() {
    let (Ok(bin), Ok(tool)) = (
        std::env::var("DRIVE_TEST_DESKTOP"),
        std::env::var("DRIVE_TEST_XDOTOOL"),
    ) else {
        skip("DRIVE_TEST_DESKTOP or DRIVE_TEST_XDOTOOL is not set");
        return;
    };
    let Some(w) = World::configured("", "pairing_seconds = 600\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bus = Bus::start();
    let portal = Portal::start(&bus);
    let ring = Keyring::program().map(|p| Keyring::start(&p, &bus, w.dir.path(), true));
    let mut seen = 0;
    let dir = |name: &str| {
        let p = w.dir.path().join(name);
        fs::create_dir_all(&p).unwrap();
        p
    };
    let put = |p: PathBuf, text: &str| {
        fs::write(&p, text).unwrap();
        p
    };

    let a = Computer::new(&w, "first", &bin, &tool, &bus);
    let kit = dir("safe").join("my kit.txt");
    portal.pick(&[]);
    a.fill(&w.service.url, "first passphrase", Some("kit words"));
    // Cancel in the dialog keeps the form; the second try goes through.
    let q = portal.asked(&mut seen);
    assert!(q.save && q.name.as_deref() == Some("drive-recovery-kit.txt"));
    whole_rounds(&a.home.join("rounds"), "turn", 2);
    assert!(a.cli(&["status"])["vault"].is_null());
    portal.pick(&[&kit]);
    a.v.keys(&["Return"]);
    portal.asked(&mut seen);
    until("the vault", || !a.cli(&["status"])["vault"].is_null());
    assert!(fs::read_to_string(&kit).unwrap().len() > 100);
    // The owner opens the saved kit again, before anything calls it good.
    a.v.wait_for("Open the kit that you saved");
    a.v.picture("22-prove");
    assert_ne!(a.cli(&["status"])["recovery"], "recovery-ready");
    portal.pick(&[&kit]);
    a.v.press("modal-ok");
    let q = portal.asked(&mut seen);
    assert!(!q.save && !q.folders);
    a.v.wait_for("The kit opens this vault. Storage was not read independently yet.");
    // The kit opens only with the passphrase that the form asked for.
    let kit_path = kit.display().to_string();
    let words = put(dir("safe").join("words"), "kit words\n");
    let refused = a.cli(&["test-kit", &kit_path]);
    assert_eq!(refused["ok"], false, "{refused}");
    let words = words.display().to_string();
    let proved = a.cli(&["test-kit", &kit_path, "--kit-passphrase-file", &words]);
    assert_eq!(proved["recovery"], "recovery-ready", "{proved}");
    a.v.picture("23-ready");
    // The window offers the keyring, turned on.
    assert_eq!(a.cli(&["status"])["keyring"]["on"], ring.is_some());
    a.v.keys(&["Escape"]);
    a.v.wait_gone("copy-note");
    a.v.wait_for("This folder is empty");
    a.v.picture("24-empty");
    // The vault has the name that the form suggested.
    a.v.wait_for("My files");

    // Two files through the dialog, then a folder.
    let files = dir("files");
    let one = put(files.join("letter ä.txt"), "a letter");
    let two = put(files.join("list.txt"), "a list");
    portal.pick(&[&one, &two]);
    a.v.press("upload");
    a.v.keys(&["Return"]);
    let q = portal.asked(&mut seen);
    assert!(q.multiple && !q.folders && !q.save);
    until("the uploads", || a.names("/").len() == 2);
    let trip = dir("Trip");
    fs::create_dir(trip.join("Day 1")).unwrap();
    put(trip.join("Day 1/plan.txt"), "walk");

    // A folder and a file by dropping them on the list.
    let three = put(files.join("dropped file.txt"), "dropped");
    drop_files(&a.v.display, (600, 400), &[&trip, &three]);
    until("the drop", || {
        a.names("/").contains(&"dropped file.txt".to_string())
            && a.names("/Trip/Day 1") == ["plan.txt"]
    });
    a.v.wait_gone("not in the vault yet");
    a.v.wait_for("dropped file.txt");
    a.v.picture("25-files");

    // A name that is taken and a link in one drop: after the decision the
    // link is named, since nothing else says that it is missing.
    put(files.join("dropped file.txt"), "changed since");
    let link = files.join("shortcut");
    std::os::unix::fs::symlink(&one, &link).unwrap();
    // Below the rows, as on a folder it would go into that one.
    drop_files(&a.v.display, (1100, 640), &[&three, &link]);
    a.v.wait_for("skip");
    a.v.picture("25-taken");
    a.v.keys(&["Tab", "Tab", "Return"]);
    a.v.wait_for("copy-note");
    a.v.picture("25-left-out");
    a.v.keys(&["Escape"]);
    assert!(!a.names("/").iter().any(|n| n.starts_with("shortcut")));

    // The folder comes back through the dialog.
    let inbox = dir("in");
    portal.pick(&[&inbox]);
    // A press would open the folder, so the keyboard selects it.
    a.v.press("dropped file.txt");
    a.v.keys(&["Home"]);
    a.v.picture("26-picked");
    a.v.keys(&["shift+F10"]);
    a.v.press("Download");
    let q = portal.asked(&mut seen);
    assert!(q.folders);
    until("the download", || {
        fs::read(inbox.join("Trip/Day 1/plan.txt")).is_ok_and(|b| b == b"walk")
    });
    // The message leads there, and the file manager is told which file.
    a.v.press("toast-show");
    until("the file manager", || !portal.shown().is_empty());
    let shown = portal.shown().remove(0);
    assert!(
        shown.ends_with("/Trip/Day%201/plan.txt") || shown.ends_with("/in/plan.txt"),
        "{shown}"
    );

    // A double click opens a copy that nobody can take for the file, and
    // the lock removes it.
    a.v.press_twice("letter ä.txt");
    until("the copy", || {
        fs::read(a.home.join("shown")).is_ok_and(|b| b == b"a letter")
    });
    let copy = fs::read_to_string(a.home.join("opened")).unwrap();
    let copy = PathBuf::from(copy.lines().last().unwrap());
    assert!(copy.exists() && copy.ends_with("letter ä.txt"));

    // A new passphrase: the old one opens nothing any more.
    a.v.press("nav-settings");
    a.v.reach("passphrase");
    a.v.press("passphrase");
    for words in [
        "first passphrase",
        "a later passphrase",
        "a later passphrase",
    ] {
        a.v.write(words);
        a.v.keys(&["Return"]);
    }
    a.v.wait_gone("modal-ok");
    let locked = || a.cli(&["status"])["locked"] == true;
    a.v.keys(&["ctrl+l"]);
    until("the lock", locked);
    assert!(!copy.exists(), "a decrypted copy outlived the lock");
    a.v.wait_for("Unlock passphrase");
    a.v.write("first passphrase");
    a.v.keys(&["Return"]);
    a.v.wait_for("error");
    assert!(locked());
    a.v.keys(&["ctrl+a"]);
    a.v.write("a later passphrase");
    a.v.keys(&["Return"]);
    until("the unlock", || !locked());
    a.v.wait_for("row-0");

    // A daemon that hangs is said after the ten seconds of a question, which
    // a window without the focus asks every five. The word goes when it
    // answers again.
    a.signal("-STOP");
    let start = std::time::Instant::now();
    a.v.wait_for("restart-daemon");
    assert!(start.elapsed() < Duration::from_secs(18));
    a.v.picture("26-hangs");
    a.signal("-CONT");
    a.v.wait_gone("restart-daemon");
    a.v.wait_for("row-0");
    // The button ends one that never answers and starts another.
    let before = a.pid();
    a.signal("-STOP");
    a.v.press("restart-daemon");
    until("another daemon", || a.pid() != before);
    until("its answer", || a.cli(&["status"])["protocol"] == 1);
    // The keyring unlocks it by itself, where there is one.
    if ring.is_some() {
        until("the unlock with the keyring", || !locked());
    } else {
        a.v.wait_for("Unlock passphrase");
        a.v.write("a later passphrase");
        a.v.keys(&["Return"]);
        until("the unlock", || !locked());
    }
    a.v.wait_for("row-0");

    // The daemon that the button started leads a session of its own, so
    // nothing that ends the window or its group reaches it.
    let pid = a.pid();
    let stat = fs::read_to_string(format!("/proc/{}/stat", pid.trim())).unwrap();
    let after = stat.rsplit_once(") ").unwrap().1;
    let ids: Vec<&str> = after.split(' ').skip(2).take(2).collect();
    assert_eq!(ids, [pid.trim(); 2], "group and session of the daemon");

    // A second start brings this window forward and ends.
    let again = Command::new(&bin)
        .env("DISPLAY", &a.v.display)
        .env("DRIVE_HOME", &a.home)
        .env("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json")
        .env_remove("WAYLAND_DISPLAY")
        .status()
        .unwrap();
    assert!(again.success());

    // A second computer joins with its code, typed on the first.
    let b = Computer::new(&w, "second", &bin, &tool, &bus);
    b.fill(&w.service.url, "second passphrase", None);
    until("the request", || {
        a.cli(&["pairings"])["pairings"]
            .as_array()
            .is_some_and(|p| p.len() == 1)
    });
    // Cancel takes the request back, so that nobody approves it later.
    b.v.wait_for("copy-code");
    b.v.press("back");
    until("no request", || {
        a.cli(&["pairings"])["pairings"]
            .as_array()
            .is_some_and(|p| p.is_empty())
    });
    b.v.press("Join an existing vault");
    b.v.picture("26-again");
    b.v.press("Unlock passphrase");
    b.v.write("second passphrase");
    b.v.keys(&["Return"]);
    b.v.write("second passphrase");
    b.v.keys(&["Return"]);
    until("the second request", || {
        a.cli(&["pairings"])["pairings"]
            .as_array()
            .is_some_and(|p| p.len() == 1)
    });
    // The state leaves the code out while the daemon asks the service.
    let mut code = String::new();
    until("the code", || {
        code = b.cli(&["status"])["pairingCode"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        !code.is_empty()
    });
    b.v.wait_for("copy-code");
    b.v.picture("27-code");
    a.v.press("nav-devices");
    a.v.wait_for("approve-0");
    a.v.picture("28-asks");
    a.v.press("approve-0");
    a.v.write(&code);
    a.v.keys(&["Tab"]);
    a.v.write("second computer");
    a.v.picture("29-typed");
    a.v.keys(&["Return"]);
    until("the second computer", || {
        b.cli(&["status"])["head"].is_number()
    });
    until("its files", || b.names("/Trip/Day 1") == ["plan.txt"]);
    // It says once what it could not check, with the number of the revision.
    b.v.wait_for("This device sees the vault for the first time.");
    let head = b.v.wait_for("said-1").label;
    let now = a.cli(&["status"])["head"].to_string();
    assert!(head.contains(&format!("revision {now} ")), "{now}: {head}");
    b.v.picture("30-first-sight");
    b.v.keys(&["Escape"]);
    b.v.wait_gone("copy-note");
    b.v.wait_for("Trip");
    b.v.picture("30-joined");

    // The daemon that the button started outlives the group of the window.
    a.v.end_group();
    assert!(a.cli(&["status"])["head"].is_number());
}

/// Every device is lost. A new computer has the kit, its passphrase and a
/// copy of the storage: the files come back into a folder before anybody
/// signs in, with the bytes that the recovery reader gives, and then the
/// same vault comes into a new one with its versions.
#[test]
fn a_kit_brings_everything_back_through_the_window() {
    let (Ok(bin), Ok(tool)) = (
        std::env::var("DRIVE_TEST_DESKTOP"),
        std::env::var("DRIVE_TEST_XDOTOOL"),
    ) else {
        skip("DRIVE_TEST_DESKTOP or DRIVE_TEST_XDOTOOL is not set");
        return;
    };
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let archives = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/archives");
    let archives = fs::canonicalize(archives).unwrap();
    let kit = archives.join("kit-passphrase/vault.kit");
    let store = archives.join("history/store");
    let words = fs::read_to_string(archives.join("kit-passphrase/passphrase.txt")).unwrap();
    let words = words.trim();
    // What the reader restores is what the window has to restore.
    let by_reader = w.dir.path().join("by-reader");
    let r = Command::new(reader())
        .args(["restore", "--key-file"])
        .arg(archives.join("history/vault.kit"))
        .arg("--source")
        .arg(&store)
        .arg("--output")
        .arg(&by_reader)
        .output()
        .unwrap();
    assert!(r.status.success(), "{r:?}");
    let expected = restored(&by_reader);
    assert!(expected.len() > 2);

    let bus = Bus::start();
    let portal = Portal::start(&bus);
    let mut seen = 0;
    let a = Computer::new(&w, "rescue", &bin, &tool, &bus);
    let v = &a.v;
    a.begin();
    v.press("old");
    v.picture("40-kit");
    portal.pick(&[&kit]);
    v.press("choose-old-kit");
    let q = portal.asked(&mut seen);
    assert!(!q.folders && !q.save);
    portal.pick(&[&store]);
    v.press("choose-storage");
    assert!(portal.asked(&mut seen).folders);
    until("the folder in its field", || {
        v.find("choose-storage-0")
            .is_some_and(|c| c.label == "filled")
    });
    v.press("look");
    // The kit has a passphrase, which the window learns only now.
    v.wait_for("old-error");
    v.picture("41-kit-words");
    v.press("Passphrase of the kit");
    v.write(words);
    v.keys(&["Return"]);
    v.wait_for("choose-to");
    v.picture("42-look");
    let state = || a.cli(&["restore-recovered", "status"]);
    assert_eq!(state()["state"], "checked");
    let out = w.dir.path().join("restored");
    fs::create_dir(&out).unwrap();
    portal.pick(&[&out]);
    v.press("choose-to");
    assert!(portal.asked(&mut seen).folders);
    v.wait_for("old-free");
    v.picture("43-folder");
    // The look has written nothing.
    assert!(fs::read_dir(&out).unwrap().next().is_none());
    v.press("Restore here");
    until("the restore", || state()["state"] == "complete");
    v.wait_for("Everything is restored");
    v.picture("44-restored");
    assert_eq!(restored(&out), expected);
    assert!(a.cli(&["status"])["vault"].is_null());

    // The same kit once more, now for a new vault with all versions.
    v.press("old-new");
    v.wait_for("look");
    v.press("look");
    v.reach("bring");
    v.press("bring");
    v.reach("old-go");
    v.picture("45-import-look");
    v.press("old-go");
    v.press("old-create");
    let import = || a.cli(&["import-recovered", "status"]);
    assert_eq!(import()["state"], "waitingForVault");
    v.picture("46-waits");
    v.press("Address of the service");
    v.write(&w.service.url);
    v.keys(&["Return"]);
    until("the sign-in", || {
        a.cli(&["status"])["account"]["signedIn"] == true
    });
    v.press("create");
    v.press("Unlock passphrase");
    v.write("a new passphrase");
    v.keys(&["Return"]);
    v.write("a new passphrase");
    let new_kit = w.dir.path().join("new kit.txt");
    portal.pick(&[&new_kit]);
    v.reach("agree");
    v.press("agree");
    v.reach("go");
    v.press("go");
    assert!(portal.asked(&mut seen).save);
    until("the vault", || !a.cli(&["status"])["vault"].is_null());
    portal.pick(&[&new_kit]);
    v.press("modal-ok");
    let q = portal.asked(&mut seen);
    assert!(!q.save && !q.folders);
    until("the import", || import()["state"] == "complete");
    let r = import();
    assert_eq!(r["problemCount"], 0, "{r}");
    assert_eq!(r["versionsDone"], r["versions"], "{r}");
    v.wait_for("copy-note");
    v.keys(&["Escape"]);
    v.wait_gone("copy-note");
    v.picture("47-imported");
    // Its own kit restores the new vault with the same current files.
    let again = w.dir.path().join("again");
    let current = |kit: &Path, store: &Path, out: &Path| {
        let r = Command::new(reader())
            .args(["restore", "--current-only", "--key-file"])
            .arg(kit)
            .arg("--source")
            .arg(store)
            .arg("--output")
            .arg(out)
            .output()
            .unwrap();
        assert!(r.status.success(), "{r:?}");
        restored(out)
    };
    let old = current(
        &archives.join("history/vault.kit"),
        &store,
        &w.dir.path().join("old-current"),
    );
    assert_eq!(current(&new_kit, &w.target, &again), old);
}
