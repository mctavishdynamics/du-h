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
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_drive-service"))
            .arg("--config")
            .arg(&w.service.config)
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
