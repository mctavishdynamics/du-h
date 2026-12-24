//! What a person decides about a transfer (TransferStates, UploadContract,
//! DownloadContract, SourceConsistency): canceling a download, a destination
//! that changed since the upload was queued, another folder for a download,
//! a changed source, a damaged replica, and the commands of the command
//! line for the trash and the versions. Needs DRIVE_TEST_DATABASE_URL; see
//! `common`.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{json, Value};

const MIB: usize = 1 << 20;

struct Bench {
    w: World,
    d: DaemonProc,
    paths: drive_daemon::paths::Paths,
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

impl Bench {
    fn new() -> Option<Self> {
        Self::with_targets("")
    }

    fn with_targets(extra: &str) -> Option<Self> {
        let w = World::with_targets(extra)?;
        let drive = workspace_bin("drive-daemon", "drive");
        let (token, pass) = (w.dir.path().join("token"), w.dir.path().join("pass"));
        fs::write(&token, w.idp.token("owner")).unwrap();
        fs::write(&pass, "a passphrase\n").unwrap();
        let home = w.dir.path().join("device");
        let d = DaemonProc::spawn(&drive, &home, "");
        let paths = drive_daemon::paths::Paths {
            state: home.join("state"),
            runtime: home.join("run"),
        };
        let b = Self { w, d, paths };
        b.ok(&[
            "create-vault",
            "--service",
            &b.w.service.url,
            "--token-file",
            &s(&token),
            "--passphrase-file",
            &s(&pass),
            "--kit-out",
            &s(&b.w.dir.path().join("kit")),
            "--name",
            "Our files",
        ]);
        // Segments go one after the other, so that a test can stop between.
        b.ok(&["limit", "--workers", "1"]);
        Some(b)
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (code, r) = self.d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    }

    fn refused(&self, args: &[&str]) -> Value {
        let (code, r) = self.d.cli(args);
        assert_ne!(code, 0, "{args:?}: {r}");
        r
    }

    /// One request as the window sends it.
    fn call(&self, r: Value) -> Result<Value, String> {
        drive_daemon::ipc::call(&self.paths, r)
    }

    fn unlock(&self) {
        let pass = s(&self.w.dir.path().join("pass"));
        self.ok(&["unlock", "--passphrase-file", &pass]);
    }

    /// A folder on this computer.
    fn dir(&self, name: &str) -> PathBuf {
        let p = self.w.dir.path().join(name);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn file(&self, folder: &str, name: &str, len: usize) -> String {
        let p = self.dir(folder).join(name);
        fs::write(&p, sample(len, &format!("{folder}/{name}"))).unwrap();
        s(&p)
    }

    fn start(&self, args: &[&str]) -> i64 {
        self.ok(args)["job"].as_i64().unwrap()
    }

    fn job(&self, id: i64) -> Value {
        self.ok(&["jobs"])["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["job"] == id)
            .unwrap()
            .clone()
    }

    fn until(&self, what: &str, id: i64, f: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let j = self.job(id);
            if f(&j) {
                return j;
            }
            assert!(Instant::now() < end, "timed out: {what}: {j}");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn wait(&self, id: i64) -> (i32, Value) {
        self.d.cli(&["wait", &id.to_string(), "--timeout", "60"])
    }

    /// Waits for a block and gives the choices that the job offers.
    fn blocked(&self, id: i64, why: &str) -> Value {
        let (code, j) = self.wait(id);
        assert_eq!(code, 5, "{j}");
        assert!(j["reason"].as_str().unwrap().starts_with(why), "{j}");
        j["resolutions"].clone()
    }

    fn done(&self, id: i64) -> Value {
        let (code, j) = self.wait(id);
        assert_eq!(code, 0, "{j}");
        j
    }

    fn resume(&self, id: i64, choice: &[&str]) {
        let id = id.to_string();
        let mut args = vec!["resume", &id];
        args.extend(choice);
        self.ok(&args);
    }

    fn names(&self, folder: &str) -> Vec<String> {
        self.ok(&["ls", folder])["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap().into())
            .collect()
    }

    fn versions(&self, path: &str) -> Vec<Value> {
        self.ok(&["versions", path])["versions"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn read(&self, path: &str) -> Vec<u8> {
        let to = self.dir(&drive_archive::Id::random().hex());
        self.ok(&["download", path, &s(&to), "--wait"]);
        let name = path.rsplit('/').next().unwrap();
        fs::read(to.join(name)).unwrap()
    }

    /// The rows of the journal for a job: its ranges, and the confirmed.
    fn ranges(&self, id: i64) -> (i64, i64) {
        let conn = rusqlite::Connection::open(self.paths.journal()).unwrap();
        conn.query_row(
            "SELECT count(*), coalesce(sum(confirmed), 0) FROM segments WHERE job = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    }

    /// Queues an upload that rests before it publishes.
    fn resting(&self, file: &str, to: &str) -> i64 {
        self.ok(&["limit", "--upload", "128K"]);
        let id = self.start(&["upload", file, to]);
        self.ok(&["pause", &id.to_string()]);
        self.ok(&["limit", "--upload", "none"]);
        id
    }
}

fn partials(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".drive-partial-")
        })
        .collect()
}

fn skip() {
    eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
}

#[test]
fn a_download_is_canceled_in_every_state_before_its_file() {
    let Some(b) = Bench::new() else { return skip() };
    b.ok(&["upload", &b.file("a", "big.bin", 4 * MIB), "/", "--wait"]);
    let begin = |name: &str| {
        b.ok(&["limit", "--download", "1M"]);
        let to = b.dir(name);
        let id = b.start(&["download", "/big.bin", &s(&to)]);
        b.until("a durable range", id, |j| {
            j["confirmedBytes"].as_u64() >= Some(MIB as u64)
        });
        assert_eq!(partials(&to).len(), 1);
        (id, to)
    };
    let gone = |id: i64, to: &Path| {
        let end = Instant::now() + Duration::from_secs(10);
        while !partials(to).is_empty() || b.ranges(id).0 != 0 {
            assert!(Instant::now() < end, "the partial file or its ranges stay");
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(b.job(id)["state"], "canceled");
        assert!(!to.join("big.bin").exists());
    };
    // While it runs.
    let (id, to) = begin("running");
    b.ok(&["cancel", &id.to_string()]);
    gone(id, &to);
    b.refused(&["cancel", &id.to_string()]);
    // While it is paused.
    let (id, to) = begin("paused");
    b.ok(&["pause", &id.to_string()]);
    b.ok(&["cancel", &id.to_string()]);
    gone(id, &to);
    // While the device is locked: the place of the file is not known then,
    // so the unlock removes it.
    let (id, to) = begin("locked");
    b.ok(&["lock"]);
    b.ok(&["cancel", &id.to_string()]);
    assert_eq!(b.job(id)["state"], "canceled");
    b.unlock();
    gone(id, &to);
    // While it is blocked, after everything was fetched.
    b.ok(&["limit", "--download", "2M"]);
    let to = b.dir("blocked");
    let id = b.start(&["download", "/big.bin", &s(&to)]);
    b.until("a durable range", id, |j| {
        j["confirmedBytes"].as_u64() > Some(0)
    });
    fs::write(to.join("big.bin"), "mine").unwrap();
    b.blocked(id, "name collision");
    b.ok(&["cancel", &id.to_string()]);
    assert_eq!(fs::read(to.join("big.bin")).unwrap(), b"mine");
    assert!(partials(&to).is_empty());
    assert_eq!(b.ranges(id).0, 0);
}

#[test]
fn an_upload_whose_signature_may_be_sent_is_not_canceled() {
    let Some(mut b) = Bench::new() else {
        return skip();
    };
    b.d.restart("before-commit");
    b.unlock();
    let id = b.start(&["upload", &b.file("a", "a.txt", 10), "/"]);
    assert_eq!(b.d.expect_exit(), 87);
    b.d.restart("");
    let r = b.refused(&["cancel", &id.to_string()]);
    assert!(r["error"].as_str().unwrap().contains("signature"), "{r}");
    b.unlock();
    b.done(id);
    assert_eq!(b.versions("/a.txt").len(), 1);
}

#[test]
fn a_destination_that_changed_asks_the_owner() {
    let Some(mut b) = Bench::new() else {
        return skip();
    };
    let both = json!(["newVersion", "keepBoth"]);
    // Queued for a free name, which another upload takes meanwhile.
    let first = b.file("a", "x.txt", MIB);
    let late = b.resting(&first, "/");
    b.ok(&["upload", &b.file("b", "x.txt", 2000), "/", "--wait"]);
    b.resume(late, &[]);
    assert_eq!(b.blocked(late, "name collision"), both);
    assert_eq!(b.versions("/x.txt").len(), 1, "nothing was added silently");
    // Trying again changes nothing, and a choice that does not fit is an
    // error that leaves the job as it is.
    b.resume(late, &[]);
    b.blocked(late, "name collision");
    let n = late.to_string();
    b.refused(&["resume", &n, "--restart"]);
    b.refused(&["resume", &n, "--to", &s(&b.dir("to"))]);
    b.refused(&["resume", "--keep-both"]);
    assert_eq!(b.job(late)["state"], "blocked");
    b.resume(late, &["--new-version"]);
    b.done(late);
    assert_eq!(b.versions("/x.txt").len(), 2);
    assert_eq!(b.read("/x.txt"), fs::read(&first).unwrap());
    b.refused(&["resume", &n, "--new-version"]);

    // Queued to follow a version that is no longer the current one.
    let third = b.file("c", "x.txt", MIB + 3);
    let late = b.resting(&third, "/");
    b.ok(&["upload", &b.file("d", "x.txt", 4000), "/", "--wait"]);
    b.resume(late, &[]);
    assert_eq!(b.blocked(late, "name collision"), both);
    b.resume(late, &["--keep-both"]);
    assert_eq!(b.done(late)["name"], "x (2).txt");
    assert_eq!(b.versions("/x.txt").len(), 3);
    assert_eq!(b.read("/x (2).txt"), fs::read(&third).unwrap());

    // The file that it follows went away; such a job can be canceled.
    let late = b.resting(&third, "/");
    b.ok(&["trash", "/x.txt"]);
    b.resume(late, &[]);
    b.blocked(late, "name collision");
    b.ok(&["cancel", &late.to_string()]);
    assert_eq!(b.names("/"), ["x (2).txt"]);

    // A folder in the way has no versions.
    let late = b.resting(&first, "/");
    b.ok(&["mkdir", "/x.txt"]);
    b.resume(late, &[]);
    assert_eq!(b.blocked(late, "name collision"), json!(["keepBoth"]));
    b.refused(&["resume", &late.to_string(), "--new-version"]);
    b.resume(late, &["--keep-both"]);
    b.done(late);
    assert_eq!(b.names("/"), ["x (2).txt", "x (3).txt", "x.txt"]);

    // Queued while the vault is out of reach: the first look counts.
    let y = b.file("a", "y.txt", 10);
    b.ok(&["upload", &y, "/", "--wait"]);
    b.w.service.stop();
    b.d.restart("");
    b.unlock();
    let id = b.start(&["upload", &b.file("b", "y.txt", 20), "/"]);
    b.w.service.restart("");
    b.done(id);
    assert_eq!(b.versions("/y.txt").len(), 2);
}

#[test]
fn names_that_look_alike_come_together_or_ask() {
    let Some(b) = Bench::new() else { return skip() };
    let (low, up) = (b.file("a", "f.txt", 10), b.file("a", "F.TXT", 20));
    b.ok(&["upload", &low, "/", "--wait"]);
    // The other one alone is a collision; with the pair it is not. A name
    // that the source folder does not hold gives no permission.
    let upload = |file: &str, more: Value| {
        let mut r = json!({"op": "upload", "source": file, "dest": "/"});
        for (k, v) in more.as_object().unwrap() {
            r[k] = v.clone();
        }
        b.call(r).unwrap()["job"].as_i64().unwrap()
    };
    let id = upload(&up, json!({}));
    b.blocked(id, "name collision");
    b.resume(id, &["--new-version"]);
    b.done(id);
    assert_eq!(
        b.versions("/f.txt").len(),
        2,
        "the name that is there stays"
    );
    let alone = b.file("b", "F.TXT", 30);
    let id = upload(&alone, json!({"alike": ["f.txt"]}));
    b.blocked(id, "name collision");
    b.ok(&["cancel", &id.to_string()]);
    b.done(upload(&up, json!({"alike": ["f.txt"]})));
    assert_eq!(b.names("/"), ["F.TXT", "f.txt"]);
    // `ask` never adds a version to a file that is there.
    let id = upload(&low, json!({"collision": "ask"}));
    b.blocked(id, "name collision");
    // The choice at once, from the command line.
    let r = b.ok(&["upload", &low, "/", "--keep-both"]);
    assert_eq!(r["name"], "f (2).txt");
    b.done(r["job"].as_i64().unwrap());
    let id = upload(&alone, json!({"collision": "newVersion"}));
    b.done(id);
    assert_eq!(b.versions("/F.TXT").len(), 2);
}

#[test]
fn a_blocked_download_moves_to_another_folder_with_its_ranges() {
    let Some(b) = Bench::new() else { return skip() };
    let file = b.file("a", "big.bin", 3 * MIB + 7);
    let data = fs::read(&file).unwrap();
    b.ok(&["upload", &file, "/", "--wait"]);
    let vault = fs::read_dir(b.w.target.join(drive_archive::layout::OBJECTS_PREFIX))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let aside = b.w.dir.path().join("aside");
    // Blocks after every range is durable.
    let begin = |name: &str| {
        b.ok(&["limit", "--download", "2M"]);
        let to = b.dir(name);
        let id = b.start(&["download", "/big.bin", &s(&to)]);
        b.until("a durable range", id, |j| {
            j["confirmedBytes"].as_u64() > Some(0)
        });
        fs::write(to.join("big.bin"), "mine").unwrap();
        assert_eq!(b.blocked(id, "name collision"), json!(["folder"]));
        assert_eq!(b.ranges(id), (4, 4));
        b.ok(&["limit", "--download", "none"]);
        (id, to)
    };
    let (id, from) = begin("one");
    let n = id.to_string();
    b.refused(&["resume", &n, "--keep-both"]);
    b.refused(&["resume", &n, "--to", &s(&from.join("missing"))]);
    let r = json!({"op": "resume", "job": id, "resolution": "folder"});
    assert!(b.call(r).is_err(), "a folder is needed");
    // Nothing is fetched again: the objects are away.
    fs::rename(&vault, &aside).unwrap();
    let to = b.dir("two");
    b.resume(id, &["--to", &s(&to)]);
    b.done(id);
    fs::rename(&aside, &vault).unwrap();
    assert_eq!(fs::read(to.join("big.bin")).unwrap(), data);
    assert_eq!(fs::read(from.join("big.bin")).unwrap(), b"mine");
    assert!(partials(&from).is_empty() && partials(&to).is_empty());

    // A range that was damaged on the first disk is fetched again.
    let (id, from) = begin("three");
    let partial = partials(&from).remove(0);
    let mut bytes = fs::read(&partial).unwrap();
    bytes[MIB + 5] ^= 1;
    fs::write(&partial, bytes).unwrap();
    let to = b.dir("four");
    b.resume(id, &["--to", &s(&to)]);
    b.done(id);
    assert_eq!(fs::read(to.join("big.bin")).unwrap(), data);
    assert!(partials(&from).is_empty() && partials(&to).is_empty());

    // So is everything when the first disk is gone, over two choices.
    let (id, from) = begin("five");
    let taken = b.dir("six");
    fs::write(taken.join("big.bin"), "also mine").unwrap();
    b.resume(id, &["--to", &s(&taken)]);
    b.blocked(id, "name collision");
    fs::remove_dir_all(&from).unwrap();
    let to = b.dir("seven");
    b.resume(id, &["--to", &s(&to)]);
    b.done(id);
    assert_eq!(fs::read(to.join("big.bin")).unwrap(), data);
    assert_eq!(fs::read(taken.join("big.bin")).unwrap(), b"also mine");
    assert!(partials(&taken).is_empty() && partials(&to).is_empty());
}

#[test]
fn a_changed_source_starts_over_from_the_current_file() {
    let Some(b) = Bench::new() else { return skip() };
    let file = b.file("a", "doc.bin", 3 * MIB);
    b.ok(&["limit", "--upload", "1M"]);
    let id = b.start(&["upload", &file, "/"]);
    b.until("a receipt", id, |j| {
        j["confirmedBytes"].as_u64() >= Some(MIB as u64)
    });
    b.ok(&["pause", &id.to_string()]);
    b.ok(&["limit", "--upload", "none"]);
    let new = sample(2 * MIB + 9, "the new content");
    fs::write(&file, &new).unwrap();
    b.resume(id, &[]);
    assert_eq!(b.blocked(id, "source changed"), json!(["restart"]));
    b.refused(&["resume", &id.to_string(), "--new-version"]);
    // Without a file there is nothing to start from.
    let away = format!("{file}.away");
    fs::rename(&file, &away).unwrap();
    b.refused(&["resume", &id.to_string(), "--restart"]);
    assert_eq!(b.job(id)["state"], "blocked");
    fs::rename(&away, &file).unwrap();
    b.resume(id, &["--restart"]);
    let j = b.done(id);
    assert_eq!(j["size"], new.len());
    assert_eq!(j["segmentsSent"], 3, "every segment of the new file");
    assert_eq!(b.read("/doc.bin"), new);
    assert_eq!(b.versions("/doc.bin").len(), 1);
    let states: Vec<String> = b.w._rt.block_on(async {
        let pool = sqlx::PgPool::connect(&b.w.db).await.unwrap();
        sqlx::query_scalar("SELECT state FROM upload_sessions ORDER BY state")
            .fetch_all(&pool)
            .await
            .unwrap()
    });
    assert!(states.contains(&"fenced".to_string()), "{states:?}");
}

#[test]
fn one_file_gets_the_names_of_a_folder_download() {
    let Some(b) = Bench::new() else { return skip() };
    // The name of the name map itself is never free.
    let map = "restore-name-map.json";
    let file = b.file("a", map, 100);
    b.ok(&["upload", &file, "/", "--wait"]);
    let to = b.dir("in");
    let r = b.ok(&["download", &format!("/{map}"), &s(&to)]);
    assert_eq!(r["name"], "restore-name-map ~1.json");
    b.done(r["job"].as_i64().unwrap());
    assert_eq!(
        fs::read(to.join("restore-name-map ~1.json")).unwrap(),
        fs::read(&file).unwrap()
    );
    let doc: Value = serde_json::from_slice(&fs::read(to.join(map)).unwrap()).unwrap();
    assert_eq!(doc["entries"][0]["originalName"], map);
    assert_eq!(doc["entries"][0]["writtenPath"], "restore-name-map ~1.json");
    // A name that needs no mapping leaves no map, and the probe no trace.
    b.ok(&["upload", &b.file("a", "plain.txt", 5), "/", "--wait"]);
    let to = b.dir("plain");
    b.ok(&["download", "/plain.txt", &s(&to), "--wait"]);
    assert_eq!(fs::read_dir(&to).unwrap().count(), 1);
}

#[test]
fn a_damaged_segment_comes_from_the_next_replica() {
    let dir = tempfile::tempdir().unwrap();
    let replica = dir.path().join("replica");
    let Some(b) = Bench::with_targets(&format!(
        "[[targets]]\nkind = \"server-local\"\nid = \"replica\"\nroot = \"{}\"\nreplica = true\n",
        replica.display()
    )) else {
        return skip();
    };
    let file = b.file("a", "big.bin", 2 * MIB + 5);
    b.ok(&["upload", &file, "/", "--wait"]);
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let c = b.ok(&["coverage"]);
        let t = c["targets"].as_array().unwrap();
        assert_eq!(t.len(), 2, "{c}");
        if t.iter().all(|t| t["covered"] == c["head"]) {
            break;
        }
        assert!(Instant::now() < end, "{c}");
        std::thread::sleep(Duration::from_millis(100));
    }
    // Flips one byte of the largest object below a root.
    let damage = |root: &Path| {
        let vault = fs::read_dir(root.join(drive_archive::layout::OBJECTS_PREFIX))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let mut all: Vec<_> = fs::read_dir(vault)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        all.sort_by_key(|p| (fs::metadata(p).unwrap().len(), p.clone()));
        let p = all.pop().unwrap();
        let mut bytes = fs::read(&p).unwrap();
        let at = bytes.len() / 2;
        bytes[at] ^= 1;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(&p, bytes).unwrap();
    };
    damage(&b.w.target);
    // While the good copy is out of reach the job waits and names the damage.
    let hidden = dir.path().join("hidden");
    fs::rename(&replica, &hidden).unwrap();
    let to = b.dir("zero");
    let id = b.start(&["download", "/big.bin", &s(&to)]);
    let j = b.until("the wait", id, |j| j["state"] == "waitingForNetwork");
    let (what, why) = (j["incident"].as_str(), j["reason"].as_str().unwrap());
    assert!(what.is_some_and(|w| w.contains("from replica 0")), "{j}");
    assert!(why.contains("did not verify from replica 0"), "{why}");
    let _ = fs::remove_dir_all(&replica);
    fs::rename(&hidden, &replica).unwrap();
    b.done(id);
    assert_eq!(
        fs::read(to.join("big.bin")).unwrap(),
        fs::read(&file).unwrap()
    );
    let to = b.dir("one");
    let id = b.start(&["download", "/big.bin", &s(&to)]);
    let j = b.done(id);
    let what = j["incident"].as_str().unwrap();
    assert!(
        what.contains("from replica 0") && what.contains("replica 1 gave it"),
        "{what}"
    );
    assert_eq!(
        fs::read(to.join("big.bin")).unwrap(),
        fs::read(&file).unwrap()
    );
    // No replica is good: the job names the segment and who gave it.
    damage(&replica);
    let to = b.dir("two");
    let id = b.start(&["download", "/big.bin", &s(&to)]);
    let (code, j) = b.wait(id);
    assert_eq!(code, 3, "{j}");
    let why = j["reason"].as_str().unwrap();
    assert!(why.starts_with("integrity: segment "), "{why}");
    assert!(why.contains("replica 0, replica 1"), "{why}");
    assert!(!to.join("big.bin").exists());
}

#[test]
fn a_paused_upload_says_when_its_session_ends() {
    let Some(b) = Bench::new() else { return skip() };
    b.ok(&["limit", "--upload", "1M", "--download", "1M"]);
    let id = b.start(&["upload", &b.file("a", "big.bin", 3 * MIB), "/"]);
    let j = b.until("a receipt", id, |j| {
        j["confirmedBytes"].as_u64() >= Some(MIB as u64)
    });
    assert!(j["expiresAt"].is_null(), "it is not paused");
    let heard = clock();
    std::thread::sleep(Duration::from_millis(200));
    b.ok(&["pause", &id.to_string()]);
    let at = b.job(id)["expiresAt"].as_u64().unwrap();
    assert!(at.abs_diff(heard + 30 * 86400) <= 3, "{at}");
    // The time of the last activity counts, not that of a later look.
    let conn = rusqlite::Connection::open(b.paths.journal()).unwrap();
    conn.execute("UPDATE jobs SET active_at = active_at - 1000", [])
        .unwrap();
    assert_eq!(b.job(id)["expiresAt"], at - 1000);
    b.ok(&["limit", "--upload", "none"]);
    b.resume(id, &[]);
    assert!(b.done(id)["expiresAt"].is_null());
    // A download has no session.
    let id = b.start(&["download", "/big.bin", &s(&b.dir("in"))]);
    b.ok(&["pause", &id.to_string()]);
    assert_eq!(b.job(id)["state"], "paused");
    assert!(b.job(id)["expiresAt"].is_null());
}

#[test]
fn the_command_line_reaches_the_trash_and_the_versions() {
    let Some(b) = Bench::new() else { return skip() };
    let vault = b.call(json!({"op": "view", "view": "vault"})).unwrap();
    assert_eq!(vault["name"], "Our files", "the name of the creation");
    let first = b.file("a", "x.txt", 11);
    b.ok(&["mkdir", "/In"]);
    b.ok(&["upload", &first, "/In", "--wait"]);
    let j = b.ok(&["upload", &b.file("b", "x.txt", 22), "/In/", "--wait"]);
    assert_eq!(j["vaultPath"], "/In/x.txt");
    let j = b.ok(&["download", "/In/x.txt", &s(&b.dir("path")), "--wait"]);
    assert_eq!(j["vaultPath"], "/In/x.txt");
    b.ok(&["lock"]);
    assert!(b.job(1)["vaultPath"].is_null());
    b.unlock();
    let v = b.versions("/In/x.txt");
    assert_eq!(v.len(), 2);
    assert_eq!(
        (&v[0]["size"], &v[0]["current"]),
        (&json!(22), &json!(true))
    );
    let old = v[1]["revision"].to_string();
    b.refused(&["restore-version", "/In/x.txt", "9999"]);
    b.ok(&["restore-version", "/In/x.txt", &old]);
    assert_eq!(b.read("/In/x.txt"), fs::read(&first).unwrap());
    assert_eq!(b.versions("/In/x.txt").len(), 2);

    // Destinations and the top of the vault.
    b.refused(&["mkdir", "/In/x.txt/sub"]);
    b.refused(&["mv", "/In", "/In"]);
    b.refused(&["mv", "/In", "/In/x.txt"]);
    for args in [
        &["rename", "/", "y"][..],
        &["mv", "/", "/In"],
        &["trash", "/"],
        &["purge", "/", "--yes"],
    ] {
        b.refused(args);
    }

    b.ok(&["trash", "/In/x.txt"]);
    let t = b.ok(&["trash-list"]);
    let item = &t["items"][0];
    assert_eq!(
        (&item["name"], &item["from"]),
        (&json!("x.txt"), &json!("/In"))
    );
    assert_eq!(item["daysLeft"], 30);
    let id = item["id"].as_str().unwrap().to_string();
    b.ok(&["upload", &first, "/In", "--wait"]);
    let r = b.refused(&["untrash", "/In/x.txt"]);
    assert_eq!(r["code"], "nameCollision", "{r}");
    b.ok(&["trash", "/In"]);
    let r = b.refused(&["untrash", &id]);
    assert_eq!(r["code"], "folderGone", "{r}");
    b.ok(&["untrash", &id, "--to", "/"]);
    assert_eq!(b.names("/"), ["x.txt"]);
    b.ok(&["untrash", "/In"]);
    b.ok(&["trash", "/x.txt"]);
    b.refused(&["untrash", &id, "--to", "/In"]);
    b.ok(&["untrash", &id, "--to", "/In", "--keep-both"]);
    assert_eq!(b.names("/In"), ["x (2).txt", "x.txt"]);

    // The text for people.
    let text = |args: &[&str]| {
        let out = std::process::Command::new(&b.d.bin)
            .args(args)
            .env("DRIVE_HOME", &b.d.home)
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    };
    b.ok(&["trash", "/In/x.txt"]);
    let t = text(&["trash-list"]);
    assert!(t.contains("x.txt  from /In  30 days left"), "{t}");
    let t = text(&["versions", "/In/x (2).txt"]);
    assert!(t.contains("11 bytes") && t.contains("current"), "{t}");
    assert!(text(&["coverage"]).contains("covers the head"));
    let t = text(&["purge", "/In"]);
    assert!(t.contains("copies already held by others"), "{t}");
}
