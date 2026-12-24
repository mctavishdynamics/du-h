//! The mount of a vault by the daemon, against the service: what programs
//! save arrives as ordinary uploads, and a lock, a crash and a full vault
//! lose nothing in silence. See `spec/desktop/VaultMount.pi`.

mod common;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use common::*;
use serde_json::{json, Value};

/// A world with a mounted vault, or none where a test cannot run.
fn mounted(limits: &str) -> Option<(World, Desk, PathBuf)> {
    if !Path::new("/dev/fuse").exists() {
        skip("this machine has no FUSE");
        return None;
    }
    let Some(w) = World::configured("", limits) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return None;
    };
    let desk = Desk::new(&w);
    let dir = desk.dir.join("Vault");
    desk.ok(&["mount", &desk.at("Vault")]);
    Some((w, desk, dir))
}

fn mount_of(desk: &Desk) -> Value {
    desk.ok(&["status"])["mount"].clone()
}

fn all_sent(desk: &Desk) {
    until("the staging files", || mount_of(desk)["staged"] == 0);
}

fn unlock(desk: &Desk) {
    desk.ok(&["unlock", "--passphrase-file", &desk.at("pass")]);
}

fn unmounted(dir: &Path) -> bool {
    !drive_files::helper::is_ours(dir)
}

#[test]
fn what_programs_save_arrives_and_survives_a_crash() {
    let Some((w, mut desk, dir)) = mounted("") else {
        return;
    };
    let data = sample(3_300_000, "MARKER-mount");
    fs::create_dir(dir.join("Photos")).unwrap();
    fs::write(dir.join("Photos/a.bin"), &data).unwrap();
    all_sent(&desk);
    // It is an ordinary upload, with its evidence in the list.
    let jobs = desk.ok(&["jobs"])["jobs"].clone();
    let job = &jobs.as_array().unwrap()[0];
    assert_eq!(
        (&job["state"], &job["name"]),
        (&json!("complete"), &json!("a.bin"))
    );
    assert_eq!(job["vaultPath"], "/Photos/a.bin");
    assert!(job["source"].is_null(), "{job}");
    assert_eq!(fs::read(dir.join("Photos/a.bin")).unwrap(), data);
    let stored = every_stored_byte(&w.target);
    assert!(!contains(&stored, b"MARKER-mount") && !contains(&stored, b"Photos"));

    // The daemon dies while a file is staged and another is being written.
    fs::write(dir.join("closed.txt"), "MARKER-closed").unwrap();
    let mut open = File::create(dir.join("open.txt")).unwrap();
    open.write_all(b"MARKER-open").unwrap();
    let _ = desk.d.child.kill();
    let _ = desk.d.child.wait();
    drop(open);
    let state = every_stored_byte(&desk.d.home.join("state"));
    assert!(!contains(&state, b"MARKER-"), "plaintext beside the vault");
    assert!(!contains(&state, b"closed.txt"), "a name beside the vault");
    desk.d.restart("");
    until("the dead mount", || unmounted(&dir));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    unlock(&desk);
    until("the mount", || mount_of(&desk)["mounted"] == true);
    assert_eq!(fs::read(dir.join("open.txt")).unwrap(), b"MARKER-open");
    all_sent(&desk);
    for (name, text) in [("closed.txt", "MARKER-closed"), ("open.txt", "MARKER-open")] {
        assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), text);
        let v = desk.ok(&["versions", &format!("/{name}")]);
        assert_eq!(v["versions"].as_array().unwrap().len(), 1, "{v}");
    }

    let gone = desk.ok(&["unmount"]);
    assert_eq!(gone["staged"], 0);
    assert!(unmounted(&dir));
    assert!(desk.refused(&["unmount"]).contains("not mounted"));
    desk.d.restart("");
    unlock(&desk);
    desk.d.rounds("turn", 3);
    assert!(unmounted(&dir), "it was ended for good");
}

#[test]
fn a_lock_takes_the_mount_away_and_a_later_unlock_sends_the_rest() {
    let Some((_w, desk, dir)) = mounted("") else {
        return;
    };
    fs::write(dir.join("a.txt"), "first").unwrap();
    all_sent(&desk);
    let mut reading = File::open(dir.join("a.txt")).unwrap();
    let mut writing = File::create(dir.join("b.txt")).unwrap();
    writing.write_all(b"half").unwrap();
    let r = desk.ok(&["lock"]);
    assert_eq!(r["staged"], 1, "{r}");
    assert!(unmounted(&dir));
    assert!(reading.read(&mut [0; 5]).is_err());
    assert!(writing.write_all(b"more").is_err());
    desk.d.rounds("turn", 3);
    assert!(unmounted(&dir), "a locked vault is not mounted");
    assert!(desk
        .refused(&["mount", &desk.at("Other")])
        .contains("locked"));
    unlock(&desk);
    until("the mount", || mount_of(&desk)["mounted"] == true);
    all_sent(&desk);
    assert_eq!(fs::read(dir.join("b.txt")).unwrap(), b"half");

    // Folders that it must not cover.
    desk.file("plain", b"x");
    desk.ok(&["unmount"]);
    let full = desk.folder("full");
    fs::write(Path::new(&full).join("x"), "x").unwrap();
    assert!(desk.refused(&["mount", &full]).contains("not empty"));
    assert!(desk
        .refused(&["mount", &desk.at("plain")])
        .contains("not a folder"));
    let own = desk.d.home.join("state/files/x");
    assert!(desk
        .refused(&["mount", own.to_str().unwrap()])
        .contains("drive itself"));
    assert!(!own.exists());
}

#[test]
fn a_full_vault_is_an_error_and_what_was_written_stays() {
    let Some((_w, desk, dir)) = mounted("quota_bytes = 2000000\n") else {
        return;
    };
    let mut f = File::create(dir.join("large.bin")).unwrap();
    let e = f.write_all(&vec![1; 5_000_000]).unwrap_err();
    assert_eq!(e.raw_os_error(), Some(122), "EDQUOT");
    drop(f);
    fs::remove_file(dir.join("large.bin")).unwrap();
    // What the service refuses later waits with its reason, and its contents
    // stay readable until the person gives it up.
    let other = desk.file("other.bin", &sample(1_400_000, "other"));
    desk.ok(&["upload", &other, "/", "--wait"]);
    let data = sample(1_000_000, "late");
    fs::write(dir.join("late.bin"), &data).unwrap();
    let blocked = || {
        let jobs = desk.ok(&["jobs"])["jobs"].clone();
        let find = |j: &&Value| j["name"] == "late.bin" && j["state"] == "blocked";
        jobs.as_array().unwrap().iter().find(find).cloned()
    };
    until("the refusal", || blocked().is_some());
    let job = blocked().unwrap();
    assert!(job["reason"].as_str().unwrap().contains("quota"), "{job}");
    assert_eq!(mount_of(&desk)["staged"], 1);
    assert_eq!(fs::read(dir.join("late.bin")).unwrap(), data);
    desk.ok(&["cancel", &job["job"].to_string()]);
    all_sent(&desk);
    assert!(!dir.join("late.bin").exists());
}

/// The user service runs the daemon without the right to gain privileges, and
/// `fusermount3` needs them, so the service manager starts the helper.
#[test]
fn a_daemon_that_may_not_rise_mounts_through_the_service_manager() {
    let manager = std::process::Command::new("systemctl")
        .args(["--user", "show", "--property=Version"])
        .output();
    if !manager.is_ok_and(|o| o.status.success()) {
        return skip("no service manager of the user");
    }
    // It holds for this thread and for the daemon that it starts.
    rustix::thread::set_no_new_privs(true).unwrap();
    let Some((_w, mut desk, dir)) = mounted("") else {
        return;
    };
    fs::write(dir.join("a.txt"), "through the manager").unwrap();
    all_sent(&desk);
    assert_eq!(fs::read(dir.join("a.txt")).unwrap(), b"through the manager");
    desk.ok(&["lock"]);
    assert!(unmounted(&dir));
    unlock(&desk);
    until("the mount", || mount_of(&desk)["mounted"] == true);
    let _ = desk.d.child.kill();
    let _ = desk.d.child.wait();
    desk.d.restart("");
    until("the dead mount", || unmounted(&dir));
}
