//! The desktop window on a virtual display, driven with the keyboard and
//! the mouse, against a daemon and the service. What the window did is
//! checked through the daemon's own command line. DRIVE_TEST_DESKTOP names
//! the built window (see desktop/), DRIVE_TEST_XDOTOOL the xdotool program;
//! also needs DRIVE_TEST_DATABASE_URL, Xvfb and FFmpeg. SHOTS=<folder>
//! saves pictures of the surfaces.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use common::screen::{until, Screen};
use common::*;

/// The button in the message about a change.
const UNDO: (i32, i32) = (840, 745);

#[test]
fn the_window_unlocks_browses_and_changes_the_vault() {
    let (Ok(bin), Ok(tool)) = (
        std::env::var("DRIVE_TEST_DESKTOP"),
        std::env::var("DRIVE_TEST_XDOTOOL"),
    ) else {
        eprintln!("skipped: DRIVE_TEST_DESKTOP or DRIVE_TEST_XDOTOOL is not set");
        return;
    };
    let Some(w) = World::configured("", "pairing_seconds = 600\n") else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let drive = workspace_bin("drive-daemon", "drive");
    let home = w.dir.path().join("device");
    let s = |p: &Path| p.display().to_string();
    let (token, pass) = (w.dir.path().join("token"), w.dir.path().join("pass"));
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "window passphrase\n").unwrap();
    let d = DaemonProc::spawn(&drive, &home, "");
    let ok = |args: &[&str]| {
        let (code, r) = d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    };
    ok(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--kit-out",
        &s(&w.dir.path().join("kit")),
        "--label",
        "test computer",
    ]);
    // The kit proves itself before recovery counts as ready.
    let r = ok(&["test-kit", &s(&w.dir.path().join("kit"))]);
    assert_eq!(r["recovery"], "recovery-ready");
    ok(&["mkdir", "/Holiday"]);
    let files = w.dir.path().join("files");
    fs::create_dir_all(&files).unwrap();
    fs::write(files.join("notes.txt"), b"some notes\n").unwrap();
    let photo = files.join("photo.png");
    let st = Command::new("/usr/bin/ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=900x600:rate=1",
            "-frames:v",
            "1",
        ])
        .arg(&photo)
        .status()
        .unwrap();
    assert!(st.success());
    ok(&["upload", &s(&files.join("notes.txt")), "/", "--wait"]);
    ok(&["upload", &s(&photo), "/", "--wait"]);
    ok(&["access", "add", "copy", "--source", &s(&w.target)]);
    ok(&["access", "check", "copy"]);
    ok(&["lock"]);

    let names = |path: &str| -> Vec<String> {
        let (_, r) = d.cli(&["ls", path]);
        r["entries"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|e| e["name"].as_str().unwrap().to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    let locked = || d.cli(&["status"]).1["locked"] == true;

    let v = Screen::open(&bin, &tool, &home);
    v.picture("01-locked");
    // A wrong passphrase stays locked; the field has the focus at once.
    v.write("wrong one");
    v.keys(&["Return"]);
    std::thread::sleep(Duration::from_secs(2));
    assert!(locked());
    v.picture("02-refused");
    v.keys(&["ctrl+a"]);
    v.write("window passphrase");
    v.keys(&["Return"]);
    until("the unlock", || !locked());
    std::thread::sleep(Duration::from_secs(2));
    v.picture("03-files");

    // The list has the focus: folder, notes.txt, photo.png.
    v.keys(&["Down", "Down", "Down", "space"]);
    std::thread::sleep(Duration::from_secs(1));
    v.picture("04-panel");
    v.keys(&["space", "Up", "F2"]);
    v.picture("05-rename");
    // The name without its extension is selected.
    v.write("diary");
    v.keys(&["Return"]);
    until("the rename", || {
        names("/").contains(&"diary.txt".to_string())
    });
    std::thread::sleep(Duration::from_secs(1));
    v.keys(&["Home", "Down", "Delete"]);
    until("the trash", || {
        !names("/").contains(&"diary.txt".to_string())
    });

    // Undo brings it back; then the menu of the right button trashes it.
    v.picture("05-undo");
    v.click(UNDO.0, UNDO.1);
    until("the undo", || names("/").contains(&"diary.txt".to_string()));
    std::thread::sleep(Duration::from_secs(1));
    v.right_click(400, 140);
    v.picture("05-menu");
    v.keys(&["End", "Return"]);
    until("the trash again", || {
        !names("/").contains(&"diary.txt".to_string())
    });
    // A dialog that is open has the keyboard: Delete changes nothing behind
    // it, and Tab does not lead there.
    v.right_click(400, 140);
    v.keys(&["Down", "Down", "Return"]);
    std::thread::sleep(Duration::from_secs(1));
    v.picture("05-versions");
    v.keys(&["Delete"]);
    v.keys(&["Tab"; 20]);
    v.keys(&["Delete", "Escape"]);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(names("/"), ["Holiday", "photo.png"]);

    // A photo that comes while the window is open gets its picture there.
    let late = files.join("late.png");
    fs::copy(&photo, &late).unwrap();
    ok(&["upload", &s(&late), "/", "--wait"]);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !v.has_color(305, 126, 26, 26) {
        assert!(std::time::Instant::now() < deadline, "no thumbnail");
        std::thread::sleep(Duration::from_secs(1));
    }
    v.picture("05-late");
    ok(&["trash", "/late.png"]);
    std::thread::sleep(Duration::from_secs(1));

    // By size downwards, and as a grid, where the arrows go sideways.
    v.click(1045, 78);
    v.picture("05-sorted");
    v.click(1206, 42);
    v.keys(&["Home", "Right"]);
    std::thread::sleep(Duration::from_millis(500));
    v.picture("05-grid");
    v.click(1206, 42);

    // Search in another case, and back.
    v.keys(&["ctrl+f"]);
    v.write("PHOTO");
    std::thread::sleep(Duration::from_secs(1));
    v.picture("06-search");
    v.keys(&["Escape"]);

    // Into the folder and a new folder there, with the mouse.
    v.keys(&["Home", "Return"]);
    std::thread::sleep(Duration::from_secs(1));
    v.click(938, 42);
    v.write("Beach");
    v.picture("07-new-folder");
    v.keys(&["Return"]);
    until("the new folder", || names("/Holiday") == ["Beach"]);

    // The tree of the sidebar unfolds and folds again; what is below it
    // moves, so the clicks that follow prove both.
    std::thread::sleep(Duration::from_secs(1));
    v.click(75, 71);
    v.click(100, 142);
    std::thread::sleep(Duration::from_millis(500));
    v.picture("07-tree");
    v.click(75, 71);
    let head = d.cli(&["status"]).1["head"].as_u64();
    for (y, name) in [
        (113, "transfers"),
        (142, "trash"),
        (670, "storage"),
        (699, "devices"),
        (728, "settings"),
    ] {
        v.click(100, y);
        std::thread::sleep(Duration::from_millis(800));
        v.picture(&format!("08-{name}"));
    }
    // The name of the vault, in its field at the top of the settings.
    v.click(465, 347);
    v.write("Family files");
    v.keys(&["Return"]);
    until("the name", || d.cli(&["status"]).1["head"].as_u64() > head);

    // Another server: the vault is set aside, and comes back locked.
    v.picture("08-named");
    v.click(472, 639);
    v.picture("08-leave");
    v.keys(&["Tab", "Tab", "Return"]);
    until("the way out", || {
        let (code, s) = d.cli(&["status"]);
        code == 0 && s["vault"].is_null()
    });
    std::thread::sleep(Duration::from_secs(2));
    v.picture("08-aside");
    v.keys(&["Tab", "Tab", "Tab", "Return"]);
    until("the way back", || {
        let (code, s) = d.cli(&["status"]);
        code == 0 && s["vault"].is_string()
    });
    std::thread::sleep(Duration::from_secs(2));
    v.write("window passphrase");
    v.keys(&["Return"]);
    until("the unlock after the way back", || !locked());
    std::thread::sleep(Duration::from_secs(2));

    // Lock from the sidebar: the daemon is locked and stays up.
    v.click(100, 757);
    until("the lock", locked);
    v.picture("09-locked-again");

    // Another computer joins: its window copies the code, and the owner
    // pastes it into the window of this computer.
    let other = w.dir.path().join("other");
    let e = DaemonProc::spawn(&drive, &other, "");
    ok(&["unlock", "--passphrase-file", &s(&pass)]);
    let (code, r) = e.cli(&[
        "pair",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--label",
        "other computer",
    ]);
    assert_eq!(code, 0, "{r}");
    drop(v);
    let mut v = Screen::open(&bin, &tool, &other);
    v.picture("10-code");
    v.keys(&["Tab", "Return"]);
    v.picture("11-copied");
    v.above(&bin, &home);
    v.click(100, 699);
    std::thread::sleep(Duration::from_secs(5));
    v.picture("12-asks");
    v.click(1038, 138);
    v.keys(&["ctrl+v"]);
    v.picture("13-pasted");
    v.keys(&["Tab"]);
    v.write("other computer");
    v.keys(&["Tab", "Tab", "Return"]);
    until("the pairing", || {
        e.cli(&["pair-wait", "--timeout", "2"]).0 == 0
    });
    v.picture("14-approved");
}
