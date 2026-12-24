//! Two computers keep a folder the same through the service. The rules have
//! their tests in drive-files; this is about the daemon, its transfers and
//! its commands. See `spec/desktop/FolderSync.pi`.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::*;
use serde_json::{json, Value};

const QUICK: &[(&str, &str)] = &[("DRIVE_TEST_SYNC_REST_MS", "300")];

fn sync(desk: &Desk) -> Value {
    desk.ok(&["sync", "list"])["syncs"][0].clone()
}

fn synced(desk: &Desk) {
    until("the synchronization", || sync(desk)["state"] == "synced");
}

fn unlock(desk: &Desk) {
    desk.ok(&["unlock", "--passphrase-file", &desk.at("pass")]);
}

#[test]
fn a_folder_goes_into_the_vault_and_follows_it() {
    let Some(w) = World::new() else {
        return skip("DRIVE_TEST_DATABASE_URL is not set");
    };
    let mut desk = Desk::with(&w, QUICK);
    let root = PathBuf::from(desk.folder("Papers"));
    fs::write(root.join("a.txt"), "MARKER-a").unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/b.txt"), "MARKER-b").unwrap();
    fs::write(root.join("x.log"), "ignored").unwrap();
    let at = root.display().to_string();
    desk.ok(&["sync", "add", &at, "/Synced/Papers", "--ignore", "*.log"]);
    let is = |path: &str| desk.d.cli(&["versions", path]).0 == 0;
    until("the uploads", || {
        is("/Synced/Papers/a.txt") && is("/Synced/Papers/sub/b.txt")
    });
    synced(&desk);
    assert!(!is("/Synced/Papers/x.log"));
    assert_eq!(sync(&desk)["folder"], "/Synced/Papers");
    let state = every_stored_byte(&desk.d.home.join("state"));
    assert!(
        !contains(&state, b"b.txt") && !contains(&state, b"Synced"),
        "a name in the clear"
    );
    let stored = every_stored_byte(&w.target);
    assert!(!contains(&stored, b"MARKER-") && !contains(&stored, b"Papers"));

    // A change in the vault comes down, and a local one goes up as the next
    // version, noticed by the watch.
    let new = desk.file("c.txt", b"from the vault");
    desk.ok(&["upload", &new, "/Synced/Papers", "--wait"]);
    until("the download", || root.join("c.txt").exists());
    assert_eq!(fs::read(root.join("c.txt")).unwrap(), b"from the vault");
    fs::write(root.join("c.txt"), "changed here").unwrap();
    let versions = |d: &Desk| {
        d.ok(&["versions", "/Synced/Papers/c.txt"])["versions"]
            .as_array()
            .unwrap()
            .len()
    };
    until("the next version", || versions(&desk) == 2);
    synced(&desk);

    // What cannot be synchronized beside it.
    let refused = |dir: &Path, to: &str| desk.refused(&["sync", "add", dir.to_str().unwrap(), to]);
    assert!(refused(&root.join("sub"), "/Other").contains("is synchronized"));
    assert!(refused(&desk.dir, "/Other").contains("drive itself"));
    let other = PathBuf::from(desk.folder("Other"));
    assert!(refused(&other, "/Synced").contains("in or around another"));
    assert!(refused(&other, "/Synced/Papers/sub/deep").contains("in or around another"));
    assert!(!is("/Synced/Papers/sub/deep"));
    assert!(desk
        .refused(&["mount", root.join("sub").to_str().unwrap()])
        .contains("synchronized"));

    // It goes on after a crash and an unlock, and a lock stops it.
    let _ = desk.d.child.kill();
    let _ = desk.d.child.wait();
    fs::write(root.join("late.txt"), "while it was away").unwrap();
    desk.d.restart("");
    unlock(&desk);
    let is = |path: &str| desk.d.cli(&["versions", path]).0 == 0;
    until("the late file", || is("/Synced/Papers/late.txt"));
    desk.ok(&["lock"]);
    assert_eq!(sync(&desk)["state"], "locked");
    unlock(&desk);
    synced(&desk);

    // An unmounted disk deletes nothing.
    let away = desk.dir.join("away");
    fs::rename(&root, &away).unwrap();
    fs::create_dir(&root).unwrap();
    until("the stop", || sync(&desk)["state"] == "stopped");
    assert!(is("/Synced/Papers/a.txt"));
    let said = desk.ok(&["status"])["syncs"][0]["reason"].to_string();
    assert!(said.contains("marker"), "{said}");
    desk.ok(&["sync", "rejoin", &at]);
    until("the files", || {
        root.join("late.txt").exists() && root.join("sub/b.txt").exists()
    });
    synced(&desk);

    desk.ok(&["sync", "pause", &at]);
    fs::write(root.join("paused.txt"), "x").unwrap();
    desk.d.rounds("turn", 3);
    assert!(!is("/Synced/Papers/paused.txt"));
    assert_eq!(sync(&desk)["state"], "paused");
    desk.ok(&["sync", "resume", &at]);
    until("the paused file", || is("/Synced/Papers/paused.txt"));
    synced(&desk);
    desk.ok(&["sync", "remove", &at]);
    assert_eq!(desk.ok(&["sync", "list"])["syncs"], json!([]));
    assert!(root.join("a.txt").exists() && is("/Synced/Papers/a.txt"));
    assert!(!root.join(".drive-sync").exists());
}

#[test]
fn many_deletions_wait_for_the_answer_to_what_was_shown() {
    let Some(w) = World::new() else {
        return skip("DRIVE_TEST_DATABASE_URL is not set");
    };
    let desk = Desk::with(&w, QUICK);
    let root = PathBuf::from(desk.folder("Papers"));
    for i in 0..12 {
        fs::write(root.join(format!("{i}.txt")), format!("{i}")).unwrap();
    }
    let at = root.display().to_string();
    desk.ok(&["sync", "add", &at, "/Papers"]);
    until("the uploads", || sync(&desk)["files"] == 12);
    synced(&desk);
    for i in 0..12 {
        fs::remove_file(root.join(format!("{i}.txt"))).unwrap();
    }
    until("the question", || sync(&desk)["question"]["in_vault"] == 12);
    let there = |d: &Desk| {
        d.ok(&["ls", "/Papers"])["entries"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(there(&desk), 12);
    let wrong = json!({"op": "sync-approve", "sync": at, "question": "another"});
    assert!(desk.call(wrong).unwrap_err().contains("changed meanwhile"));
    desk.ok(&["sync", "keep", &at]);
    until("the files", || fs::read_dir(&root).unwrap().count() >= 13);
    synced(&desk);
    for i in 0..12 {
        fs::remove_file(root.join(format!("{i}.txt"))).unwrap();
    }
    until("the question", || sync(&desk)["question"]["in_vault"] == 12);
    desk.ok(&["sync", "approve", &at]);
    until("the trash", || there(&desk) == 0);
}
