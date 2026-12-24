//! Alerts: a target that stays away becomes one message and its return
//! another, a refused message is sent again, and no message or log names a
//! vault or the secret address. Needs DRIVE_TEST_DATABASE_URL.

mod common;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;

/// Where something else backs up the database, nothing is said about it.
#[test]
fn an_owner_without_these_backups_can_say_so() {
    let (url, got) = receiver(0);
    let Some(w) = World::configured(
        "",
        &format!("\n[alerts]\nurl = \"{url}\"\nafter_seconds = 2\ndatabase_backup = false\n"),
    ) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    new_vault(&w);
    w.sql("UPDATE vaults SET created_at = now() - interval '2 days'");
    w.sql("INSERT INTO backup_state (state) VALUES ('off')");
    std::thread::sleep(Duration::from_secs(4));
    assert!(got.lock().unwrap().is_empty());
}

const TOPIC: &str = "secret-topic-4711";

/// Each message with whether it was accepted.
type Messages = Arc<Mutex<Vec<(bool, String)>>>;

/// Takes messages like an ntfy server; refuses the first `refuse` of them.
fn receiver(refuse: usize) -> (String, Messages) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/{TOPIC}", listener.local_addr().unwrap());
    let got = Arc::new(Mutex::new(Vec::new()));
    let kept = got.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let (mut all, mut buf) = (Vec::new(), [0u8; 4096]);
            let text = loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                all.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&all).into_owned();
                let whole = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                    let head = head.to_lowercase();
                    let length = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .and_then(|l| l.parse().ok())
                        .unwrap_or(0);
                    body.len() >= length
                });
                if whole || n == 0 {
                    break text;
                }
            };
            let mut kept = kept.lock().unwrap();
            let ok = kept.len() >= refuse;
            kept.push((ok, text));
            let status = if ok { "200 OK" } else { "503 Busy" };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    (url, got)
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(40);
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn the_owner_hears_of_an_absent_target_once_and_of_its_return() {
    let tmp = tempfile::tempdir().unwrap();
    let copy = tmp.path().join("copy");
    let (url, got) = receiver(1);
    let Some(mut w) = World::configured(
        &format!(
            "[[targets]]\nkind = \"server-local\"\nid = \"copy\"\nroot = \"{}\"\nreplica = true\n",
            copy.display()
        ),
        &format!("\n[alerts]\nurl = \"{url}\"\nafter_seconds = 2\n"),
    ) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "private name.txt", b"a note");
    let dev = device_store(&w, &s);
    let copy_of = |dev: &drive_remote::RemoteStore| {
        let c = dev.coverage(vault).unwrap();
        c.targets
            .into_iter()
            .find(|t| t.target_id == "copy")
            .unwrap()
    };
    wait_for("the copy is complete and was checked", || {
        let t = copy_of(&dev);
        t.lag == 0 && t.check.as_ref().is_some_and(|c| c.lost == 0)
    });
    let count = |word: &str| {
        got.lock()
            .unwrap()
            .iter()
            .filter(|(ok, text)| *ok && text.contains(word))
            .count()
    };
    std::thread::sleep(Duration::from_secs(3));
    let early = got.lock().unwrap().clone();
    assert!(early.is_empty(), "nothing is wrong yet: {early:?}");

    // The copy goes away. The first message is refused and comes again.
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o000)).unwrap();
    wait_for("the alert", || count("copy does not answer") == 1);
    assert!(!got.lock().unwrap()[0].0, "the first one was refused");
    assert!(copy_of(&dev).failing_since.is_some());
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(count("needs attention"), 1, "one problem, one message");

    fs::set_permissions(&copy, fs::Permissions::from_mode(0o755)).unwrap();
    wait_for("the end of the alert", || count("No longer the case") == 1);
    assert!(copy_of(&dev).failing_since.is_none());

    // Damage that the check repairs is told once.
    w.service.stop();
    let objects = copy.join("archive/objects").join(vault.hex());
    let object = fs::read_dir(&objects)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&object, b"damaged").unwrap();
    let config = w.service.config.clone();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_drive-service"))
            .arg("--config")
            .arg(&config)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["check-target", "copy"]);
    run(&["test-alert"]);
    assert_eq!(count("Alerts of the drive arrive here"), 1);
    w.service.restart("");
    wait_for("the repair is told", || count("1 damaged objects") == 1);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(count("1 damaged objects"), 1);
    assert_eq!(copy_of(&dev).check.unwrap().repaired, 1);
    assert_eq!(count("missing objects"), 0, "the first copy is no message");

    // So is an object that is gone from the main storage.
    w.service.stop();
    let main = w.target.join("archive/objects").join(vault.hex());
    fs::remove_file(main.join(object.file_name().unwrap())).unwrap();
    run(&["check-target", "local-1"]);
    w.service.restart("");
    wait_for("the restore is told", || {
        count("1 missing objects at the storage local-1") == 1
    });

    // The restore test of the database backup, as the backup container
    // writes it: a failure is told, and so is the next good one.
    w.sql("INSERT INTO backup_tests (mark, finished_at, problem) VALUES ('a', now(), 'the log is gone')");
    wait_for("the failed restore test", || count("the log is gone") == 1);
    w.sql("INSERT INTO backup_tests (mark, finished_at) VALUES ('b', now() + interval '1 second')");
    wait_for("a good restore test", || count("the log is gone") == 2);
    w.sql("UPDATE backup_tests SET started_at = now() - interval '3 days', finished_at = now() - interval '3 days', problem = NULL");
    wait_for("no restore test for days", || {
        count("has passed for two days") == 1
    });

    // The vault is new, so nothing was said about backups that are off. A day
    // later it is.
    assert_eq!(count("never backed up"), 0);
    w.sql("UPDATE vaults SET created_at = now() - interval '2 days'");
    w.sql("INSERT INTO alerts (key, text, since) VALUES ('backup-never', '', now() - interval '2 hours')");
    wait_for("backups that never ran", || count("never backed up") == 1);
    w.sql("INSERT INTO backup_state (state) VALUES ('good')");
    wait_for("a good round", || count("never backed up") == 2);
    w.sql("UPDATE backup_state SET state = 'off'");
    wait_for("backups are off", || count("switched off") == 1);

    for (_, text) in got.lock().unwrap().iter() {
        assert!(
            !text.contains(&vault.hex()) && !text.contains("private name"),
            "{text}"
        );
    }
    assert!(!fs::read_to_string(&w.service.log).unwrap().contains(TOPIC));
}

fn health(w: &World, path: &str) -> (u16, serde_json::Value) {
    let r = match ureq::get(&format!("{}{path}", w.service.url)).call() {
        Ok(r) | Err(ureq::Error::Status(_, r)) => r,
        Err(e) => panic!("{e}"),
    };
    (
        r.status(),
        serde_json::from_str(&r.into_string().unwrap()).unwrap(),
    )
}

/// An empty folder in the place of the main disk is a disk that is away.
#[test]
fn an_empty_folder_is_not_the_main_disk() {
    let (url, got) = receiver(0);
    let limits = format!("\n[alerts]\nurl = \"{url}\"\nafter_seconds = 2\n");
    let Some(mut w) = World::configured("", &limits) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, kit, _) = new_vault(&w);
    add_file(&mut s, "a.txt", b"on the disk");
    let count = |word: &str| {
        let got = got.lock().unwrap();
        got.iter().filter(|(_, text)| text.contains(word)).count()
    };

    let aside = w.dir.path().join("aside");
    fs::rename(&w.target, &aside).unwrap();
    let refused = s.stage_bytes(b"new", 0, "b.txt").unwrap_err();
    assert!(refused.message.contains("targetUnavailable"), "{refused:?}");
    assert!(!w.target.exists(), "nothing is made below the mount point");
    fs::create_dir_all(w.target.join("archive")).unwrap();
    assert!(s.stage_bytes(b"new", 0, "b.txt").is_err());
    wait_for("the health", || health(&w, "/healthz").0 == 503);
    assert_eq!(health(&w, "/healthz").1["targets"]["local-1"], false);
    assert_eq!(health(&w, "/readyz").0, 200, "a restart helps no disk");
    wait_for("the alert", || count("local-1 does not answer") == 1);
    assert_eq!(fs::read_dir(w.target.join("archive")).unwrap().count(), 0);

    fs::remove_dir_all(&w.target).unwrap();
    fs::rename(&aside, &w.target).unwrap();
    wait_for("the health", || health(&w, "/healthz").0 == 200);
    wait_for("the end of the alert", || count("No longer the case") == 1);
    add_file(&mut s, "b.txt", b"new");
    assert_eq!(restore_from_root(&w, &kit, "a.txt"), b"on the disk");

    // A service from before marks knew no mark. This one takes the disk
    // into use when it shows the vault, and never an empty folder.
    w.service.stop();
    let mark = w.target.join("archive/target.json");
    let forget = |w: &World| {
        w.sql("DELETE FROM service_state WHERE name LIKE 'target-mark:%'");
        fs::remove_file(&mark).unwrap();
    };
    forget(&w);
    w.service.restart("");
    assert!(mark.exists());
    add_file(&mut s, "c.txt", b"after the update");
    w.service.stop();
    forget(&w);
    fs::rename(&w.target, &aside).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_drive-service"))
        .arg("--config")
        .arg(&w.service.config)
        .output()
        .unwrap();
    assert!(!out.status.success(), "no start without the history");
    assert!(!w.target.exists());
}

/// A copy that never ended its first check is told, a copy that is away
/// fails neither health nor readiness, and what the owner sees names it.
#[test]
fn a_copy_that_was_never_checked_is_told() {
    let (url, got) = receiver(0);
    let tmp = tempfile::tempdir().unwrap();
    let copy = tmp.path().join("copy");
    let Some(w) = World::configured(
        &format!(
            "[[targets]]\nkind = \"server-local\"\nid = \"copy\"\nroot = \"{}\"\nreplica = true\n",
            copy.display()
        ),
        &format!("\n[alerts]\nurl = \"{url}\"\nafter_seconds = 2\n"),
    ) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let told = |word: &str| got.lock().unwrap().iter().any(|(_, t)| t.contains(word));
    wait_for("the health", || health(&w, "/healthz").0 == 200);
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o000)).unwrap();
    wait_for("the copy is named", || {
        health(&w, "/healthz").1["degraded"] == serde_json::json!(["copy"])
    });
    assert_eq!(health(&w, "/healthz").0, 200);
    assert_eq!(health(&w, "/readyz").0, 200);
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o755)).unwrap();

    w.sql("DELETE FROM target_checks WHERE target_id = 'copy'");
    w.sql(
        "UPDATE target_health SET first_seen = now() - interval '10 days' WHERE target_id = 'copy'",
    );
    wait_for("the alert", || {
        told("check of the storage copy does not finish")
    });
    w.sql("INSERT INTO target_checks (target_id, checked, copied, repaired, lost, unreadable) VALUES ('copy', 9, 0, 0, 0, 2)");
    wait_for("the unreadable objects", || {
        told("2 stored objects at copy could not be read")
    });
}

/// A database that takes no change is told once, and so is its return. The
/// test message needs neither the database nor a storage.
#[test]
fn a_database_that_refuses_changes_is_told() {
    let (url, got) = receiver(0);
    let limits = format!("\n[alerts]\nurl = \"{url}\"\nafter_seconds = 2\n");
    let Some(mut w) = World::configured("", &limits) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let count = |word: &str| {
        let got = got.lock().unwrap();
        got.iter().filter(|(_, text)| text.contains(word)).count()
    };
    let name = w.db.rsplit_once('/').unwrap().1.to_string();
    let connections = "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity \
         WHERE datname = current_database() AND pid <> pg_backend_pid()";
    w.admin(&[format!(
        "ALTER DATABASE {name} SET default_transaction_read_only = on"
    )]);
    w.sql(connections);
    wait_for("the alert", || count("does not accept changes") == 1);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        count("does not accept changes"),
        1,
        "one problem, one message"
    );
    w.admin(&[format!(
        "ALTER DATABASE {name} RESET default_transaction_read_only"
    )]);
    w.sql(connections);
    wait_for("its end", || count("No longer the case: The database") == 1);

    w.service.stop();
    let config = fs::read_to_string(&w.service.config)
        .unwrap()
        .replace(&w.db, "postgres://nobody@127.0.0.1:1/none")
        .replace(&w.target.display().to_string(), "/proc/nothing");
    let other = w.dir.path().join("broken.toml");
    fs::write(&other, config).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_drive-service"))
        .arg("--config")
        .arg(&other)
        .arg("test-alert")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(count("Alerts of the drive arrive here"), 1);
}

/// Signs of life arrive while the drive works and stop when the database or
/// the main storage is away.
#[test]
fn the_silence_of_the_server_is_a_message() {
    let (url, _) = receiver(0);
    let (beat, beats) = receiver(1);
    let limits =
        format!("\n[alerts]\nurl = \"{url}\"\nheartbeat_url = \"{beat}\"\nafter_seconds = 2\n");
    let Some(w) = World::configured("", &limits) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    new_vault(&w);
    let count = || beats.lock().unwrap().iter().filter(|(ok, _)| *ok).count();
    // Until no more arrive: a round that began before may still send one.
    let silence = |what: &str| {
        wait_for(what, || {
            let before = count();
            std::thread::sleep(Duration::from_secs(4));
            count() == before
        });
    };
    let more = |what: &str| {
        let before = count();
        wait_for(what, || count() >= before + 2);
    };
    more("the signs of life");
    assert!(beats.lock().unwrap()[0].1.starts_with("GET "));

    let name = w.db.rsplit_once('/').unwrap().1.to_string();
    let end_all = "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity \
         WHERE datname = current_database() AND pid <> pg_backend_pid()";
    w.admin(&[format!(
        "ALTER DATABASE {name} SET default_transaction_read_only = on"
    )]);
    w.sql(end_all);
    silence("silence without the database");
    w.admin(&[format!(
        "ALTER DATABASE {name} RESET default_transaction_read_only"
    )]);
    w.sql(end_all);
    more("the signs of life after it");

    let aside = w.dir.path().join("aside");
    fs::rename(&w.target, &aside).unwrap();
    silence("silence without the main storage");
    fs::rename(&aside, &w.target).unwrap();
    more("the signs of life with the storage");
    assert!(!fs::read_to_string(&w.service.log).unwrap().contains(TOPIC));
}

/// A disk that fills is told before it is full, and new uploads stop while
/// the database on the same disk still has room.
#[test]
fn a_disk_that_fills_is_told_and_takes_no_new_upload() {
    let (url, got) = receiver(0);
    let limits =
        format!("disk_alert_percent = 1\n\n[alerts]\nurl = \"{url}\"\nafter_seconds = 2\n");
    let Some(mut w) = World::configured("", &limits) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let count = |words: &str| {
        let got = got.lock().unwrap();
        got.iter().filter(|(_, text)| text.contains(words)).count()
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "a.txt", b"a");
    wait_for("the alert", || {
        count("The disk of the storage local-1 is nearly full") == 1
    });
    let space = dev.coverage(vault).unwrap().targets[0].space.unwrap();
    assert!(space.free_bytes > 0 && space.free_bytes < space.total_bytes);

    // The backup container notes its own disk.
    w.sql("INSERT INTO backup_state (state, total_bytes, free_bytes) VALUES ('good', 1000, 40)");
    wait_for("the disk of the backups", || {
        count("The disk of the database backups has only") == 1
    });

    w.service.stop();
    change_config(
        &w,
        "disk_alert_percent = 1\n",
        "disk_alert_percent = 100\ndisk_reserve_bytes = 4611686018427387904\n",
    );
    w.service.restart("");
    wait_for("the end of the alert", || {
        count("No longer the case: The disk of the storage local-1") == 1
    });
    let full = s.stage_bytes(b"b", 0, "b.txt").expect_err("a full disk");
    assert!(full.message.contains("storageFull"), "{full}");
    s.mkdir("/still").expect("a change without new objects");
}

#[test]
fn the_apps_learn_the_state_of_the_database_backup() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    let now = || dev.coverage(vault).unwrap().database_backup.unwrap();
    assert_eq!(now().state, "unknown");
    w.sql("INSERT INTO backup_state (state) VALUES ('off')");
    assert_eq!(now().state, "off");
    w.sql("UPDATE backup_state SET state = 'good', at = now()");
    w.sql("INSERT INTO backup_tests (mark, finished_at, problem) VALUES ('a', now(), 'no log')");
    let good = now();
    assert_eq!(good.state, "good");
    assert!(good.at.is_some() && good.tested_at.is_some());
    assert_eq!(good.test_problem.as_deref(), Some("no log"));
    w.sql("UPDATE backup_state SET at = now() - interval '2 days'");
    assert_eq!(now().state, "late");
}
