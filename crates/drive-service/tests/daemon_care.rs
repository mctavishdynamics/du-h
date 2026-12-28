//! What the daemon does when things go wrong beside a transfer: a lock
//! while the service hangs, a folder that moves, a session that ends, a
//! name that leads out of the folder. Needs DRIVE_TEST_DATABASE_URL.

mod common;

use std::fs;
use std::net::TcpListener;
use std::time::{Duration, Instant};

use common::*;
use serde_json::json;

macro_rules! world {
    () => {
        match World::new() {
            Some(w) => w,
            None => {
                skip("DRIVE_TEST_DATABASE_URL is not set");
                return;
            }
        }
    };
}

/// A service that takes connections and never answers.
fn hang(w: &mut World) -> TcpListener {
    w.service.stop();
    let at = w.service.url.trim_start_matches("http://").to_string();
    until_ok(&at, || TcpListener::bind(&at))
}

fn within_a_second<T>(what: &str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let r = f();
    let took = start.elapsed();
    assert!(took < Duration::from_secs(1), "{what} took {took:?}");
    r
}

#[test]
fn lock_and_status_answer_at_once_while_the_service_hangs() {
    let mut w = world!();
    let desk = Desk::new(&w);
    let silent = hang(&mut w);
    std::thread::scope(|scope| {
        let ls = scope.spawn(|| desk.call(json!({"op": "ls", "path": "/"})));
        // The question is on its way to the service.
        lasts(Duration::from_millis(500));
        within_a_second("status", || desk.call(json!({"op": "status"})).unwrap());
        // What was verified before is still shown.
        let vault = json!({"op": "view", "view": "vault", "params": {}});
        within_a_second("a view", || desk.call(vault).unwrap());
        within_a_second("lock", || desk.call(json!({"op": "lock"})).unwrap());
        let s = within_a_second("status", || desk.call(json!({"op": "status"})).unwrap());
        assert_eq!(s["locked"], true);

        // An unlock whose answers come late does not undo a lock.
        let unlock =
            scope.spawn(|| desk.call(json!({"op": "unlock", "passphrase": "a passphrase"})));
        until("the unlock", || {
            desk.call(json!({"op": "status"})).unwrap()["locked"] != true
        });
        within_a_second("lock", || desk.call(json!({"op": "lock"})).unwrap());
        drop(silent);
        w.service.restart("");
        assert!(ls.join().unwrap().is_err(), "a late answer was given");
        let _ = unlock.join().unwrap();
    });
    let s = desk.call(json!({"op": "status"})).unwrap();
    assert_eq!((&s["locked"], &s["online"]), (&json!(true), &json!(false)));
    desk.unlock();
    desk.ok(&["ls", "/"]);
}

#[test]
fn downloads_can_be_canceled_and_leave_nothing() {
    let w = world!();
    let desk = Desk::new(&w);
    let data = sample(4 << 20, "MARKER-cancel");
    let f = desk.file("a.bin", &data);
    let old = std::time::UNIX_EPOCH + Duration::from_secs(1_580_000_000);
    fs::File::options()
        .write(true)
        .open(&f)
        .unwrap()
        .set_modified(old)
        .unwrap();
    desk.ok(&["upload", &f, "/", "--wait"]);
    desk.ok(&["limit", "--download", "400K"]);
    let get = |to: &str| {
        desk.ok(&["download", "/a.bin", &desk.folder(to)])["job"]
            .as_i64()
            .unwrap()
    };
    let some = |to: &str| {
        until("a partial file", || !desk.entries(to).is_empty());
    };
    let empty = |to: &str| {
        until("nothing is left", || desk.entries(to).is_empty());
    };
    let cancel = |job: i64| desk.ok(&["cancel", &job.to_string()]);

    let job = get("running");
    some("running");
    cancel(job);
    desk.wait(job, "canceled");
    empty("running");

    let job = get("paused");
    some("paused");
    desk.ok(&["pause", &job.to_string()]);
    cancel(job);
    desk.wait(job, "canceled");
    empty("paused");

    // Canceled while nobody can know the folder: the unlock cleans up.
    let job = get("locked");
    some("locked");
    desk.ok(&["lock"]);
    cancel(job);
    desk.unlock();
    empty("locked");

    desk.ok(&["limit", "--download", "none"]);
    desk.folder("blocked");
    desk.file("blocked/a.bin", b"mine");
    let job = get("blocked");
    desk.wait(job, "blocked");
    cancel(job);
    desk.wait(job, "canceled");
    assert_eq!(desk.entries("blocked"), ["a.bin"]);
    assert_eq!(fs::read(desk.dir.join("blocked/a.bin")).unwrap(), b"mine");

    // One that ends well has the time of its source.
    let job = get("good");
    desk.wait(job, "complete");
    let got = desk.dir.join("good/a.bin");
    assert_eq!(fs::read(&got).unwrap(), data);
    assert_eq!(fs::metadata(&got).unwrap().modified().unwrap(), old);

    // One that fails leaves nothing either.
    let objects = w.target.join(drive_archive::layout::OBJECTS_PREFIX);
    let vault = fs::read_dir(&objects).unwrap().next().unwrap().unwrap();
    let largest = fs::read_dir(vault.path())
        .unwrap()
        .map(|e| e.unwrap())
        .max_by_key(|e| e.metadata().unwrap().len())
        .unwrap();
    fs::remove_file(largest.path()).unwrap();
    let job = get("failed");
    desk.wait(job, "failed");
    empty("failed");

    // The list is cleared of what ended.
    let n = desk.ok(&["jobs"])["jobs"].as_array().unwrap().len();
    assert_eq!(n, 7);
    desk.ok(&["jobs", "--clear"]);
    assert_eq!(desk.ok(&["jobs"])["jobs"], json!([]));
}

#[test]
fn an_upload_follows_its_folder_and_can_be_canceled_without_one() {
    let w = world!();
    let desk = Desk::new(&w);
    desk.ok(&["mkdir", "/One"]);
    desk.ok(&["mkdir", "/Two"]);
    desk.ok(&["limit", "--upload", "1M"]);
    let up = |name: &str, to: &str| {
        let f = desk.file(name, &sample(3 << 20, name));
        desk.ok(&["upload", &f, to])["job"].as_i64().unwrap()
    };
    let job = up("a.bin", "/One");
    desk.wait(job, "transferring");
    desk.ok(&["rename", "/One", "Renamed"]);
    desk.wait(job, "complete");
    let names = |p: &str| {
        let r = desk.ok(&["ls", p]);
        let list = r["entries"].as_array().unwrap().clone();
        let names = list.iter().map(|e| e["name"].as_str().unwrap().to_string());
        names.collect::<Vec<_>>()
    };
    assert_eq!(names("/Renamed"), ["a.bin"]);

    let job = up("b.bin", "/Two");
    let other = up("c.bin", "/Two");
    desk.wait(job, "transferring");
    desk.ok(&["trash", "/Two"]);
    let j = desk.wait(job, "blocked");
    assert!(
        j["reason"]
            .as_str()
            .unwrap()
            .contains("missing destination: /Two is gone"),
        "{j}"
    );
    // The name is not in the clear on the disk, nor said while locked.
    desk.ok(&["lock"]);
    assert_eq!(desk.job(job)["reason"], "missing destination");
    for f in ["journal.sqlite", "journal.sqlite-wal"] {
        let raw = fs::read(desk.d.home.join("state").join(f)).unwrap_or_default();
        assert!(!raw.windows(4).any(|w| w == b"/Two"), "{f}");
    }
    desk.unlock();
    desk.ok(&["cancel", &job.to_string()]);
    desk.wait(job, "canceled");
    // The other one goes on when its folder is back.
    desk.wait(other, "blocked");
    desk.ok(&["untrash", "/Two"]);
    desk.ok(&["resume", &other.to_string()]);
    desk.wait(other, "complete");
    assert_eq!(names("/Two"), ["c.bin"]);
}

#[test]
fn one_waiting_download_leaves_the_vault_online() {
    let w = world!();
    let desk = Desk::new(&w);
    let f = desk.file("a.bin", &sample(1 << 20, "MARKER-wait"));
    desk.ok(&["upload", &f, "/", "--wait"]);
    let objects = w.target.join(drive_archive::layout::OBJECTS_PREFIX);
    let vault = fs::read_dir(&objects).unwrap().next().unwrap().unwrap();
    // Only this object cannot be read: its place is a folder now.
    let object = fs::read_dir(vault.path())
        .unwrap()
        .map(|e| e.unwrap())
        .max_by_key(|e| e.metadata().unwrap().len())
        .unwrap()
        .path();
    let aside = desk.dir.join("aside");
    fs::rename(&object, &aside).unwrap();
    fs::create_dir(&object).unwrap();
    let job = desk.ok(&["download", "/a.bin", &desk.folder("dl")])["job"]
        .as_i64()
        .unwrap();
    desk.wait(job, "waitingForNetwork");
    for i in 0..10 {
        desk.ok(&["ls", "/"]);
        let f = desk.file(&format!("{i}.txt"), b"beside");
        desk.ok(&["upload", &f, "/", "--wait"]);
        assert_eq!(desk.ok(&["status"])["online"], true);
    }
    fs::remove_dir(&object).unwrap();
    fs::rename(&aside, &object).unwrap();
    desk.wait(job, "complete");
}

#[test]
fn a_transfer_outlives_an_ended_account_session() {
    let w = world!();
    let desk = Desk::new(&w);
    let token = desk.dir.join("token");
    let good = fs::read(&token).unwrap();
    desk.ok(&["limit", "--upload", "1M"]);
    let f = desk.file("a.bin", &sample(4 << 20, "MARKER-session"));
    let job = desk.ok(&["upload", &f, "/"])["job"].as_i64().unwrap();
    desk.wait(job, "transferring");
    fs::write(&token, w.idp.ended_token("owner")).unwrap();
    // A request of the person brings the ended session in for all.
    let _ = desk.d.cli(&["ls", "/"]);
    assert!(desk.refused(&["ls", "/"]).contains("unauthorized"));
    let j = desk.wait(job, "waitingForNetwork");
    assert!(
        j["reason"].as_str().unwrap().contains("sign in again"),
        "{j}"
    );
    assert_eq!(desk.ok(&["status"])["sessionRefused"], true);
    fs::write(&token, good).unwrap();
    desk.wait(job, "complete");
    assert_eq!(desk.ok(&["status"])["sessionRefused"], false);
}

#[test]
fn a_name_never_leads_out_of_the_chosen_folder() {
    let w = world!();
    let desk = Desk::new(&w);
    let to = desk.folder("inner/dl");
    let mut s = desk.session(&w);
    for (i, name) in ["../escape", "/tmp/drive-escape", ".."].iter().enumerate() {
        add_file(&mut s, name, format!("escape {i}").as_bytes());
    }
    add_file(&mut s, "good", b"good");
    desk.call(json!({"op": "refresh"})).unwrap();
    let r = desk
        .call(json!({"op": "view", "view": "folder", "params": {}}))
        .unwrap();
    let bad: Vec<_> = r["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["name"] != "good")
        .collect();
    assert_eq!(bad.len(), 3);
    for e in bad {
        let refused = desk.call(json!({"op": "download", "id": e["id"], "dest": to}));
        let why = refused.unwrap_err();
        assert!(why.contains("name") || why.contains('/'), "{why}");
    }
    let r = desk.call(json!({"op": "download", "path": "/../escape", "dest": to}));
    assert!(r.is_err(), "{r:?}");
    desk.ok(&["download", "/good", &to, "--wait"]);
    assert_eq!(desk.entries("inner/dl"), ["good"]);
    assert_eq!(desk.entries("inner"), ["dl"]);
}

#[test]
fn ten_thousand_ended_jobs_cost_nothing() {
    let w = world!();
    let mut desk = Desk::new(&w);
    let f = desk.file("a.txt", b"a");
    let first = desk.ok(&["upload", &f, "/", "--wait"])["job"]
        .as_i64()
        .unwrap();
    let _ = desk.d.child.kill();
    let _ = desk.d.child.wait();
    let file = desk.d.home.join("state/journal.sqlite");
    let conn = rusqlite::Connection::open(&file).unwrap();
    conn.execute_batch(&format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10000) \
         INSERT INTO jobs (operation_id, direction, state, meta, size, done, created_at, \
         updated_at) SELECT randomblob(16), direction, 'complete', meta, size, size, created_at, \
         updated_at FROM jobs, n WHERE id = {first};
         UPDATE jobs SET updated_at = updated_at - 40 * 86400 WHERE id = {first};"
    ))
    .unwrap();
    drop(conn);
    desk.d.restart("");
    desk.unlock();
    let jobs = |more: serde_json::Value| {
        let mut r = json!({"op": "jobs"});
        for (k, v) in more.as_object().unwrap() {
            r[k] = v.clone();
        }
        desk.call(r).unwrap()
    };
    jobs(json!({}));
    // The best of some: a busy computer makes one of them slow.
    let look = || {
        let start = Instant::now();
        jobs(json!({}));
        start.elapsed()
    };
    let best = (0..5).map(|_| look()).min().unwrap();
    assert!(best < Duration::from_millis(100), "{best:?}");
    let r = jobs(json!({}));
    let list = r["jobs"].as_array().unwrap();
    assert_eq!(list.len(), 200);
    assert_eq!(list[0]["name"], "a.txt");
    let again = jobs(json!({"since": r["change"]}));
    assert_eq!(again["unchanged"], true);
    let older = jobs(json!({"before": list[0]["job"], "ended": 50}));
    assert_eq!(older["jobs"].as_array().unwrap().len(), 50);
    // What ended long ago left at the start.
    assert!(desk.call(json!({"op": "job", "job": first})).is_err());
    desk.ok(&["pause"]);
    let waiting = desk.ok(&["upload", &f, "/", "--wait", "--on-collision", "version"]);
    assert_eq!(waiting["state"], "complete");
    desk.ok(&["jobs", "--clear"]);
    assert_eq!(jobs(json!({}))["jobs"], json!([]));
}

#[test]
fn a_second_daemon_touches_nothing() {
    let w = world!();
    let desk = Desk::new(&w);
    desk.ok(&["limit", "--upload", "1M"]);
    let f = desk.file("a.bin", &sample(4 << 20, "MARKER-second"));
    let job = desk.ok(&["upload", &f, "/"])["job"].as_i64().unwrap();
    desk.wait(job, "transferring");
    let scratch = desk.d.home.join("state/scratch/work");
    fs::create_dir_all(&scratch).unwrap();
    let second = std::process::Command::new(&desk.d.bin)
        .arg("daemon")
        .env("DRIVE_HOME", &desk.d.home)
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(1));
    let said = String::from_utf8_lossy(&second.stderr).into_owned();
    assert!(said.contains("already runs"), "{said}");
    assert_eq!(desk.job(job)["state"], "transferring");
    assert!(scratch.exists());
    desk.wait(job, "complete");
}

#[test]
fn a_panic_ends_the_daemon_and_the_next_one_goes_on() {
    let w = world!();
    let mut desk = Desk::new(&w);
    desk.d.restart("panic-before-commit");
    desk.unlock();
    let f = desk.file("a.txt", b"goes on");
    let job = desk.ok(&["upload", &f, "/"])["job"].as_i64().unwrap();
    assert_eq!(desk.d.expect_exit(), 70);
    desk.d.restart("");
    desk.unlock();
    desk.wait(job, "complete");
}

#[test]
fn a_cancel_without_the_service_reaches_it_later() {
    let mut w = world!();
    let desk = Desk::new(&w);
    desk.ok(&["limit", "--upload", "500K"]);
    let f = desk.file("a.bin", &sample(4 << 20, "MARKER-fence"));
    let job = desk.ok(&["upload", &f, "/"])["job"].as_i64().unwrap();
    desk.wait(job, "transferring");
    let silent = hang(&mut w);
    within_a_second("cancel", || {
        desk.call(json!({"op": "cancel", "job": job})).unwrap()
    });
    drop(silent);
    w.service.restart("");
    let open = || {
        w._rt.block_on(async {
            let pool = sqlx::PgPool::connect(&w.db).await.unwrap();
            let q = "SELECT count(*) FROM upload_sessions WHERE state = 'open'";
            sqlx::query_scalar::<_, i64>(q)
                .fetch_one(&pool)
                .await
                .unwrap()
        })
    };
    until("the session is closed", || open() == 0);
}

#[test]
fn a_kit_that_cannot_be_written_makes_no_vault() {
    let w = world!();
    let bin = workspace_bin("drive-daemon", "drive");
    let d = DaemonProc::spawn(&bin, &w.dir.path().join("device"), "");
    let at = |n: &str| w.dir.path().join(n).display().to_string();
    fs::write(at("token"), w.idp.token("owner")).unwrap();
    fs::write(at("pass"), "a passphrase\n").unwrap();
    fs::write(at("bad"), "not a session").unwrap();
    let (token, pass) = (at("token"), at("pass"));
    let make = |kit: &str, token: &str| {
        d.cli(&[
            "create-vault",
            "--service",
            &w.service.url,
            "--token-file",
            token,
            "--passphrase-file",
            &pass,
            "--kit-out",
            kit,
        ])
    };
    let vaults = || {
        w._rt.block_on(async {
            let pool = sqlx::PgPool::connect(&w.db).await.unwrap();
            let q = "SELECT count(*) FROM vaults";
            sqlx::query_scalar::<_, i64>(q)
                .fetch_one(&pool)
                .await
                .unwrap()
        })
    };
    assert_ne!(make(&at("missing/kit"), &token).0, 0);
    assert_eq!(vaults(), 0);
    // A refusal of the service leaves no empty kit.
    assert_ne!(make(&at("kit"), &at("bad")).0, 0);
    assert!(!w.dir.path().join("kit").exists());
    let (code, r) = make(&at("kit"), &token);
    assert_eq!(code, 0, "{r}");
    assert_eq!(vaults(), 1);
}

#[test]
fn a_new_passphrase_takes_over() {
    let w = world!();
    let desk = Desk::new(&w);
    let change = |old: &str, new: &str| {
        desk.call(json!({"op": "change-passphrase", "passphrase": old, "newPassphrase": new}))
    };
    assert!(change("wrong", "another").is_err());
    change("a passphrase", "another").unwrap();
    desk.ok(&["mkdir", "/After"]);
    desk.ok(&["lock"]);
    let unlock = |p: &str| desk.call(json!({"op": "unlock", "passphrase": p}));
    assert!(unlock("a passphrase").is_err());
    assert_eq!(unlock("another").unwrap()["online"], true);
}

#[test]
fn versions_come_back_are_opened_and_are_checked() {
    let mut w = world!();
    let mut desk = Desk::new(&w);
    let f = desk.file("a.txt", b"the first");
    let first = desk.ok(&["upload", &f, "/", "--wait"])["revision"].clone();
    desk.file("a.txt", b"the second one");
    desk.ok(&["upload", &f, "/", "--wait", "--on-collision", "version"]);
    let to = desk.folder("old");
    desk.ok(&[
        "download",
        "/a.txt",
        &to,
        "--version",
        &first.to_string(),
        "--wait",
    ]);
    let name = format!("a (revision {first}).txt");
    let old = desk.dir.join("old").join(&name);
    assert_eq!(fs::read(old).unwrap(), b"the first");
    assert!(desk
        .refused(&["download", "/a.txt", &to, "--version", "999"])
        .contains("no version of revision 999"));

    // A copy for a program: private, and gone after a lock and a restart.
    let open = || {
        let r = desk.call(json!({"op": "open", "path": "/a.txt"})).unwrap();
        desk.wait(r["job"].as_i64().unwrap(), "complete");
        std::path::PathBuf::from(r["file"].as_str().unwrap())
    };
    let copy = open();
    assert_eq!(fs::read(&copy).unwrap(), b"the second one");
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o077;
    assert_eq!((mode(&copy), mode(copy.parent().unwrap())), (0, 0));
    desk.ok(&["lock"]);
    assert!(!copy.exists());
    desk.unlock();
    let copy = open();
    desk.d.restart("");
    assert!(!copy.exists());
    desk.unlock();

    // Every byte is read for a check, and damage is named.
    let checks = |desk: &Desk| {
        let folder = json!({"op": "view", "view": "folder", "params": {}});
        let e = desk.call(folder).unwrap()["entries"][0].take();
        let versions = json!({"op": "view", "view": "versions", "params": {"id": e["id"]}});
        let v = desk.call(versions).unwrap()["versions"].take();
        (e["checked"].clone(), v[1]["checked"].clone())
    };
    desk.file("a.txt", b"the third one!");
    desk.ok(&["upload", &f, "/", "--wait", "--on-collision", "version"]);
    // The copies of the second version were checked when they came; nobody
    // read the third one yet.
    let (now, before) = checks(&desk);
    assert_eq!((&now, &before["ok"]), (&json!(null), &json!(true)));
    let r = desk.ok(&["verify", "/a.txt"]);
    assert_eq!(
        (&r["verified"], &r["verifiedBytes"]),
        (&json!(true), &json!(14))
    );
    desk.d.restart("");
    desk.unlock();
    let (now, _) = checks(&desk);
    assert_eq!((&now["ok"], &now["at"]), (&json!(true), &r["at"]));
    let objects = w.target.join(drive_archive::layout::OBJECTS_PREFIX);
    let vault = fs::read_dir(&objects).unwrap().next().unwrap().unwrap();
    for e in fs::read_dir(vault.path()).unwrap() {
        let p = e.unwrap().path();
        let mut b = fs::read(&p).unwrap();
        let last = b.len() - 1;
        b[last] ^= 1;
        fs::write(&p, b).unwrap();
    }
    let (code, r) = desk.d.cli(&["verify", "/a.txt"]);
    assert_eq!(code, 3, "{r}");
    assert!(r["problem"].is_string(), "{r}");
    let (now, _) = checks(&desk);
    assert_eq!((&now["ok"], &now["at"]), (&json!(false), &r["at"]));

    // A check without the service says nothing about the file.
    let id = r["version"].clone();
    w.service.stop();
    let (code, r) = desk.d.cli(&["verify", "/a.txt"]);
    assert_eq!(code, 1, "{r}");
    assert!(id.is_string() && r["error"].as_str().unwrap().contains("did not end"));
    assert_eq!(checks(&desk).0, now);
}

#[test]
fn every_unverified_file_is_checked_in_one_run() {
    let mut w = world!();
    let desk = Desk::new(&w);
    let big = vec![7u8; 400_000];
    for (name, bytes) in [
        ("a.txt", &b"first"[..]),
        ("b.bin", &big),
        ("c.txt", b"third"),
    ] {
        let f = desk.file(name, bytes);
        desk.ok(&["upload", &f, "/", "--wait"]);
    }
    desk.ok(&["verify", "/a.txt"]);
    // One object of the large file is damaged in the storage.
    let objects = w.target.join(drive_archive::layout::OBJECTS_PREFIX);
    let vault = fs::read_dir(&objects).unwrap().next().unwrap().unwrap();
    let mut damaged = 0;
    for e in fs::read_dir(vault.path()).unwrap() {
        let p = e.unwrap().path();
        let mut b = fs::read(&p).unwrap();
        if b.len() > 300_000 {
            b[150_000] ^= 1;
            fs::write(&p, b).unwrap();
            damaged += 1;
        }
    }
    assert_eq!(damaged, 1);

    let (code, r) = desk.d.cli(&["verify", "--all-unverified"]);
    assert_eq!(code, 3, "{r}");
    // The file that was checked before is not read again.
    assert_eq!((&r["all"], &r["checked"]), (&json!(2), &json!(2)), "{r}");
    assert_eq!(r["failures"][0]["path"], "/b.bin", "{r}");
    assert!(r["failures"][0]["problem"].is_string(), "{r}");
    let state = desk.call(json!({"op": "status"})).unwrap()["verification"].take();
    assert_eq!(
        (&state["run"], &state["failures"]),
        (&r["run"], &r["failures"])
    );

    // A failed outcome is an outcome, too.
    let r = desk.ok(&["verify", "--all-unverified"]);
    assert_eq!(r["all"], 0, "{r}");
    let r = desk.ok(&["verify", "--stop"]);
    assert_eq!(r["stopped"], false, "{r}");

    // Without the service a run waits, keeps nothing, and can be stopped.
    let f = desk.file("d.txt", b"fourth");
    desk.ok(&["upload", &f, "/", "--wait"]);
    w.service.stop();
    desk.call(json!({"op": "verify-all"})).unwrap();
    let ends = Instant::now() + Duration::from_secs(40);
    let state = || desk.call(json!({"op": "verify-all-status"})).unwrap();
    while state()["waiting"] != true {
        assert!(Instant::now() < ends, "{}", state());
        std::thread::sleep(Duration::from_millis(100));
    }
    let r = desk.ok(&["verify", "--stop"]);
    let (left, checked) = (&r["result"]["left"], &r["result"]["checked"]);
    assert_eq!((left, checked), (&json!(1), &json!(0)), "{r}");
    desk.ok(&["lock"]);
    let r = desk.call(json!({"op": "verify-all-status"})).unwrap();
    assert!(r["run"].is_null() && r["failures"].is_null(), "{r}");
}

#[test]
fn a_read_path_that_hangs_holds_up_nothing() {
    let w = world!();
    let desk = Desk::new(&w);
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    std::thread::scope(|scope| {
        // The path opens when it is added, and never answers after that.
        scope.spawn(|| {
            use std::io::{BufRead, BufReader, Write};
            let (mut conn, _) = silent.accept().unwrap();
            let lines = BufReader::new(conn.try_clone().unwrap()).lines();
            lines.map_while(Result::ok).any(|l| l.is_empty());
            let body = "<ListBucketResult><IsTruncated>false</IsTruncated><Contents>\
                <Key>root/archive/x</Key><Size>1</Size></Contents></ListBucketResult>";
            let head = "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length:";
            write!(conn, "{head} {}\r\n\r\n{body}", body.len()).unwrap();
        });
        desk.call(json!({
            "op": "access-add", "name": "slow", "source": "s3://bucket/root", "region": "x",
            "endpoint": format!("http://{}", silent.local_addr().unwrap()),
            "accessKey": "a", "secretKey": "b",
        }))
        .unwrap();
        let check = scope.spawn(|| desk.call(json!({"op": "access-check"})));
        // The check waits for the first answer of the path.
        let _conn = silent.accept().unwrap();
        for request in [
            json!({"op": "status"}),
            json!({"op": "view", "view": "folder", "params": {}}),
            json!({"op": "ls", "path": "/"}),
        ] {
            let start = Instant::now();
            desk.call(request.clone()).unwrap();
            let took = start.elapsed();
            assert!(took < Duration::from_millis(200), "{request} took {took:?}");
        }
        assert!(!check.is_finished());
        // The check would go on for minutes; only this daemon is ended.
        let pid = desk.d.child.id().to_string();
        let mut ended = std::process::Command::new("kill");
        ended.args(["-9", &pid]);
        assert!(ended.status().unwrap().success());
        assert!(check.join().unwrap().is_err());
    });
}

#[test]
fn a_changed_source_starts_again_as_a_new_job() {
    let w = world!();
    let desk = Desk::new(&w);
    desk.ok(&["limit", "--upload", "1M"]);
    let f = desk.file("a.bin", &sample(4 << 20, "MARKER-before"));
    let job = desk.ok(&["upload", &f, "/"])["job"].as_i64().unwrap();
    desk.wait(job, "transferring");
    let now = sample(2 << 20, "MARKER-after");
    desk.file("a.bin", &now);
    desk.wait(job, "blocked");
    desk.ok(&["limit", "--upload", "none"]);
    let again = desk.ok(&["restart", &job.to_string()])["job"]
        .as_i64()
        .unwrap();
    desk.wait(again, "complete");
    assert_eq!(desk.job(job)["state"], "canceled");
    let to = desk.folder("dl");
    desk.ok(&["download", "/a.bin", &to, "--wait"]);
    assert_eq!(fs::read(desk.dir.join("dl/a.bin")).unwrap(), now);
}

#[test]
fn a_folder_arrives_without_what_cannot_be_read() {
    let w = world!();
    let desk = Desk::new(&w);
    let mut s = desk.session(&w);
    add_file(&mut s, "good.txt", b"good");
    add_file(&mut s, "../bad", b"bad");
    desk.call(json!({"op": "refresh"})).unwrap();
    let to = desk.folder("dl");
    let r = desk.ok(&["download", "/", &to]);
    let left = r["skipped"].as_array().unwrap();
    assert_eq!(left.len(), 1, "{r}");
    assert!(left[0]["path"].as_str().unwrap().contains("bad"), "{r}");
    let jobs = r["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 1);
    desk.wait(jobs[0].as_i64().unwrap(), "complete");
    assert_eq!(desk.entries("dl/Vault"), ["good.txt"]);

    // In a folder as well, a file keeps its time.
    let f = desk.file("dated.txt", b"dated");
    let old = std::time::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
    let source = fs::File::options().write(true).open(&f).unwrap();
    source.set_modified(old).unwrap();
    desk.ok(&["mkdir", "/In"]);
    desk.ok(&["upload", &f, "/In", "--wait"]);
    let r = desk.ok(&["download", "/In", &to]);
    desk.wait(r["jobs"][0].as_i64().unwrap(), "complete");
    let got = fs::metadata(desk.dir.join("dl/In/dated.txt")).unwrap();
    assert_eq!(got.modified().unwrap(), old);
}

#[test]
fn a_kit_with_a_passphrase_opens_only_with_it() {
    let w = world!();
    let bin = workspace_bin("drive-daemon", "drive");
    let d = DaemonProc::spawn(&bin, &w.dir.path().join("device"), "");
    let at = |n: &str| w.dir.path().join(n).display().to_string();
    fs::write(at("token"), w.idp.token("owner")).unwrap();
    let paths = drive_daemon::paths::Paths {
        state: d.home.join("state"),
        runtime: d.home.join("run"),
    };
    let call = |r: serde_json::Value| drive_daemon::ipc::call(&paths, r);
    call(json!({
        "op": "create-vault", "service": w.service.url, "tokenFile": at("token"),
        "label": "desk", "passphrase": "a passphrase", "kitOut": at("kit"),
        "kitPassphrase": "for the kit",
    }))
    .unwrap();
    let test = |kit: &str, p: Option<&str>| {
        call(json!({"op": "test-kit", "path": at(kit), "passphrase": p}))
    };
    let ask = json!({"op": "test-kit", "path": at("kit")});
    let refusal = drive_daemon::ipc::ask(&paths, ask).unwrap_err();
    assert_eq!(refusal.code.as_deref(), Some("kitProtected"));
    assert!(test("kit", Some("a passphrase")).is_err());
    test("kit", Some("for the kit")).unwrap();
    // The new kit has its own passphrase.
    call(json!({
        "op": "refresh-kit", "path": at("kit"), "out": at("kit2"),
        "passphrase": "for the kit", "newPassphrase": "another",
    }))
    .unwrap();
    assert!(test("kit2", Some("for the kit")).is_err());
    test("kit2", Some("another")).unwrap();
}

#[test]
fn a_lost_kit_file_can_be_saved_again_until_one_is_tested() {
    let w = world!();
    let desk = Desk::new(&w);
    let kept = |desk: &Desk| desk.ok(&["status"])["kitKept"] == true;
    let key = fs::read(desk.d.home.join("state/keystore.sealed")).unwrap();
    assert!(!String::from_utf8_lossy(&key).contains("AGE-SECRET-KEY"));
    assert!(kept(&desk));
    desk.ok(&["lock"]);
    desk.unlock();
    let new = desk.at("again.kit");
    desk.ok(&["export-kit", "--out", &new]);
    assert!(desk
        .refused(&["export-kit", "--out", &new])
        .contains("exists"));
    desk.ok(&["test-kit", &new]);
    assert!(!kept(&desk));
    let r = desk.refused(&["export-kit", "--out", &desk.at("late.kit")]);
    assert!(r.contains("keeps no copy"), "{r}");
    assert!(!fs::exists(desk.at("late.kit")).unwrap());
}

/// The answer to the one who waited can be lost, as with a slow keyring. The
/// next one still hears that this device could compare the vault with nothing.
#[test]
fn what_joining_had_to_say_is_not_lost_with_an_answer() {
    let w = world!();
    let owner = Desk::new(&w);
    let bin = workspace_bin("drive-daemon", "drive");
    let hold = w.dir.path().join("hold");
    let fault = format!("hold-joined={}", hold.display());
    let d = DaemonProc::spawn(&bin, &w.dir.path().join("second"), &fault);
    let token = w.dir.path().join("token2").display().to_string();
    fs::write(&token, w.idp.token("owner")).unwrap();
    let paths = drive_daemon::paths::Paths {
        state: d.home.join("state"),
        runtime: d.home.join("run"),
    };
    let ask = json!({"op": "pair-status"});
    let asked = drive_daemon::ipc::call(
        &paths,
        json!({
            "op": "pair", "service": w.service.url, "tokenFile": token,
            "label": "second", "passphrase": "a passphrase",
        }),
    )
    .unwrap();
    let (request, code) = (&asked["request"], &asked["fingerprint"]);
    owner.ok(&[
        "approve",
        request.as_str().unwrap(),
        "--code",
        code.as_str().unwrap(),
        "--label",
        "second",
    ]);
    let first = {
        let (paths, ask) = (paths.clone(), ask.clone());
        std::thread::spawn(move || drive_daemon::ipc::call(&paths, ask))
    };
    until_ok("the open vault", || {
        hold.exists().then_some(()).ok_or("not yet")
    });
    let r = drive_daemon::ipc::call(&paths, ask.clone());
    fs::remove_file(&hold).unwrap();
    let r = r.unwrap();
    assert_eq!(r["state"], "paired", "{r}");
    assert_eq!(r["firstSight"], drive_client::pairing::FIRST_SIGHT);
    assert!(r["head"].as_u64().unwrap() > 0, "{r}");
    assert_eq!(first.join().unwrap().unwrap()["state"], "paired");
    // Nobody who never asked to join hears it.
    assert!(owner.refused(&["pair-wait"]).contains("no pairing"));
}

#[test]
fn a_pairing_can_be_canceled_and_begun_again() {
    let mut w = world!();
    let owner = Desk::new(&w);
    let bin = workspace_bin("drive-daemon", "drive");
    let d = DaemonProc::spawn(&bin, &w.dir.path().join("second"), "");
    let token = w.dir.path().join("token2").display().to_string();
    fs::write(&token, w.idp.token("owner")).unwrap();
    let paths = drive_daemon::paths::Paths {
        state: d.home.join("state"),
        runtime: d.home.join("run"),
    };
    let call = |r: serde_json::Value| drive_daemon::ipc::call(&paths, r);
    let pair = || {
        call(json!({
            "op": "pair", "service": w.service.url, "tokenFile": token,
            "label": "second", "passphrase": "a passphrase",
        }))
        .unwrap()
    };
    let first = pair();
    assert_eq!(
        call(json!({"op": "pair-cancel"})).unwrap()["canceled"],
        true
    );
    let again = pair();
    assert!(first["fingerprint"].is_string(), "{first}");
    assert_ne!(first["fingerprint"], again["fingerprint"], "{again}");
    // The first request is withdrawn, so that nobody approves it.
    let open = |want: usize| {
        until_ok("the open requests", || {
            let r = owner.ok(&["pairings"])["pairings"].take();
            let list = r.as_array().unwrap().clone();
            Some(list).filter(|l| l.len() == want).ok_or(r)
        })
    };
    assert_eq!(open(1)[0]["request"], again["request"]);
    // Waiting goes on without the service.
    let url = w.service.url.clone();
    w.service.stop();
    let r = call(json!({"op": "pair-status"})).unwrap();
    assert_eq!(r["state"], "pending", "{r}");
    assert!(
        r["problem"].is_string() && r["expiresAt"] == again["expiresAt"],
        "{r}"
    );
    w.service.restart("");
    assert_eq!(w.service.url, url);
    let r = call(json!({"op": "pair-status"})).unwrap();
    assert!(r["state"] == "pending" && r["problem"].is_null(), "{r}");
    call(json!({"op": "pair-cancel"})).unwrap();
    open(0);
}
