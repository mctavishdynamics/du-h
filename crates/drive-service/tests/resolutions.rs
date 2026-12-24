//! What a person decides about a transfer, and what a device does by itself
//! when a copy is damaged: a download that moves to another disk, names that
//! only look alike, a map for a name that had to change, a damaged replica,
//! the end of a paused upload, and the trash and the name of the vault from
//! the command line. Needs DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::*;
use serde_json::{json, Value};

const MIB: usize = 1 << 20;

fn world(extra: &str) -> Option<World> {
    let w = World::with_targets(extra);
    if w.is_none() {
        skip("DRIVE_TEST_DATABASE_URL is not set");
    }
    w
}

/// Waits for what a job shows.
fn sees(desk: &Desk, what: &str, id: i64, f: impl Fn(&Value) -> bool) -> Value {
    until_ok(what, || {
        let j = desk.job(id);
        if f(&j) {
            Ok(j)
        } else {
            Err(j)
        }
    })
}

fn begun(j: &Value) -> bool {
    j["confirmedBytes"].as_u64() >= Some(MIB as u64)
}

fn start(desk: &Desk, args: &[&str]) -> i64 {
    desk.ok(args)["job"].as_i64().unwrap()
}

fn journal(desk: &Desk) -> rusqlite::Connection {
    rusqlite::Connection::open(desk.d.home.join("state/journal.sqlite")).unwrap()
}

/// The folder with the objects of the only vault below a root.
fn objects(root: &Path) -> PathBuf {
    let mut all = fs::read_dir(root.join(drive_archive::layout::OBJECTS_PREFIX)).unwrap();
    all.next().unwrap().unwrap().path()
}

fn partials(dir: &str) -> Vec<PathBuf> {
    let all = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
    all.filter(|p| p.to_string_lossy().contains(".drive-partial-"))
        .collect()
}

fn names(desk: &Desk, folder: &str) -> Vec<String> {
    let r = desk.ok(&["ls", folder]);
    let all = r["entries"].as_array().unwrap().iter();
    all.map(|e| e["name"].as_str().unwrap().into()).collect()
}

#[test]
fn a_blocked_download_moves_to_another_disk_with_its_ranges() {
    let Some(w) = world("") else { return };
    let shm = Path::new("/dev/shm");
    use std::os::unix::fs::MetadataExt;
    let device = |p: &Path| fs::metadata(p).map(|m| m.dev()).ok();
    if device(shm).is_none() || device(shm) == device(w.dir.path()) {
        return skip("/dev/shm is no other file system");
    }
    let desk = Desk::new(&w);
    let data = sample(3 * MIB + 7, "big");
    let file = desk.file("big.bin", &data);
    desk.ok(&["upload", &file, "/", "--wait"]);
    let disk = tempfile::tempdir_in(shm).unwrap();
    let there = |name: &str| {
        let p = disk.path().join(name);
        fs::create_dir_all(&p).unwrap();
        p.display().to_string()
    };
    // Blocks after every range is on the disk.
    let begin = |name: &str| {
        desk.ok(&["limit", "--download", "256K"]);
        let to = desk.folder(name);
        let id = start(&desk, &["download", "/big.bin", &to]);
        sees(&desk, "a range", id, begun);
        // A new file only: were the download done already, this would replace
        // its result and prove nothing.
        fs::File::create_new(Path::new(&to).join("big.bin"))
            .and_then(|mut f| std::io::Write::write_all(&mut f, b"mine"))
            .expect("the download ended before it could be blocked");
        desk.ok(&["limit", "--download", "none"]);
        let j = desk.wait(id, "blocked");
        assert_eq!(j["resolutions"], json!(["to", "name"]), "{j}");
        (id, to)
    };
    let (id, from) = begin("one");
    // Nothing is fetched again: the objects are away.
    let (vault, aside) = (objects(&w.target), w.dir.path().join("aside"));
    fs::rename(&vault, &aside).unwrap();
    let to = there("two");
    desk.ok(&["redirect", &id.to_string(), "--to", &to]);
    desk.wait(id, "complete");
    fs::rename(&aside, &vault).unwrap();
    assert_eq!(fs::read(Path::new(&to).join("big.bin")).unwrap(), data);
    assert_eq!(fs::read(Path::new(&from).join("big.bin")).unwrap(), b"mine");
    assert!(partials(&from).is_empty() && partials(&to).is_empty());

    // A range that was damaged on the first disk is fetched again.
    let (id, from) = begin("three");
    let partial = partials(&from).remove(0);
    let mut bytes = fs::read(&partial).unwrap();
    bytes[MIB + 5] ^= 1;
    fs::write(&partial, bytes).unwrap();
    let to = there("four");
    desk.ok(&["redirect", &id.to_string(), "--to", &to]);
    desk.wait(id, "complete");
    assert_eq!(fs::read(Path::new(&to).join("big.bin")).unwrap(), data);
    assert!(partials(&from).is_empty() && partials(&to).is_empty());
}

#[test]
fn names_of_one_folder_that_look_alike_all_arrive() {
    let Some(w) = world("") else { return };
    let desk = Desk::new(&w);
    desk.folder("in/Sub");
    desk.folder("in/sub");
    for (name, text) in [
        ("in/f.txt", "low"),
        ("in/F.TXT", "up"),
        ("in/Sub/x", "1"),
        ("in/sub/x", "2"),
    ] {
        desk.file(name, text.as_bytes());
    }
    let r = desk.ok(&["upload", &desk.at("in"), "/"]);
    assert_eq!(r["skipped"], json!([]), "{r}");
    for id in r["jobs"].as_array().unwrap() {
        desk.wait(id.as_i64().unwrap(), "complete");
    }
    let mut have = names(&desk, "/in");
    have.sort();
    assert_eq!(have, ["F.TXT", "Sub", "f.txt", "sub"]);
    // The same folder again finds each of them.
    let r = desk.ok(&["upload", &desk.at("in"), "/", "--changed"]);
    assert_eq!(
        (&r["skipped"], &r["unchanged"]),
        (&json!([]), &json!(4)),
        "{r}"
    );
    // One like them from another folder is a collision.
    desk.folder("other");
    let other = desk.file("other/F.txt", b"another");
    let r = desk.ok(&["upload", &other, &desk.at("other"), "/in"]);
    assert_eq!(r["skipped"].as_array().unwrap().len(), 1, "{r}");
    // Beside them it may stand, when the person wants both.
    let id = start(
        &desk,
        &["upload", &other, "/in", "--on-collision", "keep-both"],
    );
    desk.wait(id, "complete");
    let mut have = names(&desk, "/in");
    have.sort();
    let want = ["F.TXT", "F.txt", "Sub", "f.txt", "other", "sub"];
    assert_eq!(have, want);
}

#[test]
fn one_file_with_another_name_gets_a_name_map() {
    let Some(w) = world("") else { return };
    let desk = Desk::new(&w);
    // The name of the name map itself is never free.
    let map = "restore-name-map.json";
    let file = desk.file(map, b"a file of the person");
    desk.ok(&["upload", &file, "/", "--wait"]);
    let to = desk.folder("in");
    desk.ok(&["download", &format!("/{map}"), &to, "--wait"]);
    let doc: Value = serde_json::from_slice(&fs::read(Path::new(&to).join(map)).unwrap()).unwrap();
    let e = &doc["entries"][0];
    assert_eq!(e["originalName"], map, "{doc}");
    let written = Path::new(&to).join(e["writtenPath"].as_str().unwrap());
    assert_eq!(fs::read(written).unwrap(), b"a file of the person");
    // A file of the person with that name is never written over.
    let to = desk.folder("mine");
    desk.file(&format!("mine/{map}"), b"{}");
    let r = desk.ok(&["download", &format!("/{map}"), &to, "--wait"]);
    let j = desk.job(r["job"].as_i64().unwrap());
    assert!(j["incident"].as_str().unwrap().contains("name map"), "{j}");
    assert_eq!(fs::read(Path::new(&to).join(map)).unwrap(), b"{}");
    // A name that stays as it is leaves no map.
    let plain = desk.file("plain.txt", b"plain");
    desk.ok(&["upload", &plain, "/", "--wait"]);
    let to = desk.folder("plain");
    let id = start(&desk, &["download", "/plain.txt", &to, "--wait"]);
    assert_eq!(desk.job(id)["vaultPath"], "/plain.txt");
    assert_eq!(desk.entries("plain"), ["plain.txt"]);
}

#[test]
fn a_damaged_segment_comes_from_the_next_replica() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let Some(w) = world(&format!(
        "[[targets]]\nkind = \"server-local\"\nid = \"replica\"\nroot = \"{}\"\nreplica = true\n",
        replica.display()
    )) else {
        return;
    };
    let desk = Desk::new(&w);
    let data = sample(2 * MIB + 5, "big");
    let file = desk.file("big.bin", &data);
    desk.ok(&["upload", &file, "/", "--wait"]);
    until_ok("the copy", || {
        let c = desk.ok(&["storage"]);
        let t = c["targets"].as_array().unwrap();
        if t.len() == 2 && t.iter().all(|t| t["covered"] == c["head"]) {
            Ok(())
        } else {
            Err(c)
        }
    });
    // Flips one byte of the largest object below a root.
    let damage = |root: &Path| {
        let all = fs::read_dir(objects(root)).unwrap();
        let mut all: Vec<_> = all.map(|e| e.unwrap().path()).collect();
        all.sort_by_key(|p| (fs::metadata(p).unwrap().len(), p.clone()));
        let p = all.pop().unwrap();
        let mut bytes = fs::read(&p).unwrap();
        let at = bytes.len() / 2;
        bytes[at] ^= 1;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(&p, bytes).unwrap();
    };
    damage(&w.target);
    let begin = |name: &str| {
        let to = desk.folder(name);
        let id = start(&desk, &["download", "/big.bin", &to]);
        (id, Path::new(&to).join("big.bin"))
    };
    // While the good copy is out of reach the job waits and names the damage.
    let hidden = dir.path().join("hidden");
    fs::rename(&replica, &hidden).unwrap();
    let (id, to) = begin("zero");
    let j = sees(&desk, "the wait", id, |j| j["state"] == "waitingForNetwork");
    let (what, why) = (j["incident"].as_str(), j["reason"].as_str().unwrap());
    assert!(what.is_some_and(|w| w.contains("from replica 0")), "{j}");
    assert!(why.contains("did not verify from replica 0"), "{why}");
    let _ = fs::remove_dir_all(&replica);
    fs::rename(&hidden, &replica).unwrap();
    desk.wait(id, "complete");
    assert_eq!(fs::read(to).unwrap(), data);

    let (id, to) = begin("one");
    let j = desk.wait(id, "complete");
    let what = j["incident"].as_str().unwrap();
    assert!(
        what.contains("from replica 0") && what.contains("replica 1 gave it"),
        "{what}"
    );
    assert_eq!(fs::read(to).unwrap(), data);

    // No replica is good: the job names the segment and who gave it.
    damage(&replica);
    let (id, to) = begin("two");
    let j = desk.wait(id, "failed");
    let why = j["reason"].as_str().unwrap();
    assert!(why.starts_with("integrity: segment "), "{why}");
    assert!(why.contains("replica 0, replica 1"), "{why}");
    assert!(!to.exists());
}

#[test]
fn a_paused_upload_says_when_its_session_ends() {
    let Some(w) = world("") else { return };
    let desk = Desk::new(&w);
    desk.ok(&["limit", "--upload", "1M", "--download", "1M"]);
    let file = desk.file("big.bin", &sample(16 * MIB, "big"));
    let id = start(&desk, &["upload", &file, "/"]);
    let j = sees(&desk, "a receipt", id, begun);
    assert!(j["expiresAt"].is_null(), "it is not paused");
    let heard = clock();
    lasts(Duration::from_millis(200));
    desk.ok(&["pause", &id.to_string()]);
    let at = desk.wait(id, "paused")["expiresAt"].as_u64().unwrap();
    assert!(at.abs_diff(heard + 30 * 86400) <= 3, "{at}");
    // The time of the last activity counts, not that of a later look.
    journal(&desk)
        .execute("UPDATE jobs SET active_at = active_at - 1000", [])
        .unwrap();
    assert_eq!(desk.job(id)["expiresAt"], at - 1000);
    desk.ok(&["limit", "--upload", "none"]);
    desk.ok(&["resume", &id.to_string()]);
    assert!(desk.wait(id, "complete")["expiresAt"].is_null());
    // A download has no session.
    let to = desk.folder("in");
    let id = start(&desk, &["download", "/big.bin", &to]);
    desk.ok(&["pause", &id.to_string()]);
    assert!(desk.wait(id, "paused")["expiresAt"].is_null());
}

#[test]
fn the_trash_asks_for_a_folder_and_the_vault_has_a_name_from_the_start() {
    let Some(w) = world("") else { return };
    let desk = Desk::new(&w);
    let first = desk.file("x.txt", b"first");
    desk.ok(&["mkdir", "/In"]);
    desk.ok(&["upload", &first, "/In", "--wait"]);
    desk.ok(&["trash", "/In/x.txt"]);
    let item = desk.ok(&["trash-list"])["items"][0]["id"].clone();
    let id = item.as_str().unwrap();
    desk.ok(&["upload", &first, "/In", "--wait"]);
    let refused = |args: &[&str]| {
        let (code, r) = desk.d.cli(args);
        assert_ne!(code, 0, "{args:?}: {r}");
        r
    };
    refused(&["untrash", id]);
    // Its folder is gone: nothing moves to the top by itself.
    desk.ok(&["trash", "/In"]);
    let r = refused(&["untrash", id]);
    assert!(r["error"].as_str().unwrap().contains("folder gone"), "{r}");
    assert!(names(&desk, "/").is_empty());
    desk.ok(&["untrash", id, "--to", "/"]);
    assert_eq!(names(&desk, "/"), ["x.txt"]);
    desk.ok(&["untrash", "/In"]);
    desk.ok(&["trash", "/x.txt"]);
    refused(&["untrash", id, "--to", "/In"]);
    desk.ok(&["untrash", id, "--to", "/In", "--keep-both"]);
    assert_eq!(names(&desk, "/In"), ["x (2).txt", "x.txt"]);

    // A new vault is named as it is made.
    let home = w.dir.path().join("second");
    let d = DaemonProc::spawn(&desk.d.bin, &home, "");
    let make = |name: &str| {
        d.cli(&[
            "create-vault",
            "--service",
            &w.service.url,
            "--token-file",
            &desk.at("token"),
            "--passphrase-file",
            &desk.at("pass"),
            "--kit-out",
            &desk.at("second-kit"),
            "--name",
            name,
        ])
    };
    assert_ne!(make("a/b").0, 0);
    let (code, r) = make("Our files");
    assert_eq!(code, 0, "{r}");
    assert!(r["nameProblem"].is_null(), "{r}");
    let paths = drive_daemon::paths::Paths {
        state: home.join("state"),
        runtime: home.join("run"),
    };
    let vault = json!({"op": "view", "view": "vault", "params": {}});
    let vault = drive_daemon::ipc::call(&paths, vault).unwrap();
    assert_eq!(vault["name"], "Our files", "{vault}");
}
