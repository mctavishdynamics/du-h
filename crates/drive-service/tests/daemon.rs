//! The daemon and its CLI against the service; see `common`. Jobs survive
//! the death of the daemon at fault points, confirmed segments are never
//! sent again, and a source that changed blocks its job.

mod common;

use std::fs;
use std::path::Path;

use common::*;

fn journal_counts(home: &Path, job: i64) -> (u64, u64) {
    let conn = rusqlite::Connection::open(home.join("state/journal.sqlite")).unwrap();
    let confirmed: i64 = conn
        .query_row(
            "SELECT count(*) FROM segments WHERE job = ?1 AND confirmed = 1",
            [job],
            |r| r.get(0),
        )
        .unwrap();
    let sent: i64 = conn
        .query_row("SELECT segments_sent FROM jobs WHERE id = ?1", [job], |r| {
            r.get(0)
        })
        .unwrap();
    (confirmed as u64, sent as u64)
}

#[test]
fn the_daemon_resumes_uploads_and_reconciles_commits() {
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let home = w.dir.path().join("device");
    let token = w.dir.path().join("token");
    let pass = w.dir.path().join("passphrase");
    let kit = w.dir.path().join("vault.kit");
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "correct horse battery staple\n").unwrap();
    let s = |p: &Path| p.display().to_string();

    let mut d = DaemonProc::spawn(&bin, &home, "");
    let (code, created) = d.cli(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--kit-out",
        &s(&kit),
        "--label",
        "desktop",
    ]);
    assert_eq!(code, 0, "{created}");
    assert!(kit.exists());

    // A crash after two receipts: the job resumes and confirmed segments
    // are never sent again.
    let a = w.dir.path().join("a.bin");
    let a_data = sample(5 * 1024 * 1024 + 300_000, "MARKER-daemon-a");
    fs::write(&a, &a_data).unwrap();
    d.restart("after-receipts=2");
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 0);
    let (code, queued) = d.cli(&["upload", &s(&a), "/"]);
    assert_eq!(code, 0, "{queued}");
    let job = queued["job"].as_i64().unwrap();
    assert_eq!(d.expect_exit(), 87);
    let (confirmed_before, sent_before) = journal_counts(&home, job);
    assert!(confirmed_before >= 2);
    d.restart("");
    // Locked after the restart: the job waits for the keys.
    let (_, jobs) = d.cli(&["jobs"]);
    assert!(
        jobs["jobs"][0]["name"].is_null(),
        "names stay encrypted while locked"
    );
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 0);
    let (code, done) = d.cli(&["wait", &job.to_string(), "--timeout", "120"]);
    assert_eq!(code, 0, "{done}");
    let (confirmed_after, sent_after) = journal_counts(&home, job);
    assert_eq!(confirmed_after, 6);
    assert!(
        sent_after - sent_before <= 6 - confirmed_before,
        "confirmed segments were sent again: {sent_before} -> {sent_after}, {confirmed_before} confirmed"
    );

    // A same-length edit after a crash blocks the job as source changed.
    let b = w.dir.path().join("b.bin");
    let mut b_data = sample(3 * 1024 * 1024, "MARKER-daemon-b");
    fs::write(&b, &b_data).unwrap();
    d.restart("after-receipts=1");
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 0);
    let job_b = d.cli(&["upload", &s(&b), "/"]).1["job"].as_i64().unwrap();
    assert_eq!(d.expect_exit(), 87);
    b_data[10] ^= 0xff;
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&b, &b_data).unwrap();
    d.restart("");
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 0);
    let (code, blocked) = d.cli(&["wait", &job_b.to_string(), "--timeout", "60"]);
    assert_eq!(code, 5, "{blocked}");
    assert!(
        blocked["reason"]
            .as_str()
            .unwrap()
            .contains("source changed"),
        "{blocked}"
    );

    // A crash right after the commit: the restart finds the committed
    // version and makes no second one.
    let c = w.dir.path().join("c.txt");
    fs::write(&c, b"committed once").unwrap();
    d.restart("after-commit");
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 0);
    let job_c = d.cli(&["upload", &s(&c), "/"]).1["job"].as_i64().unwrap();
    assert_eq!(d.expect_exit(), 87);
    d.restart("");
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 0);
    assert_eq!(d.cli(&["wait", &job_c.to_string(), "--timeout", "60"]).0, 0);

    // The reader restores both files from the recovery root, each once.
    let out = restore_all(&w, &kit);
    assert_eq!(fs::read(out.join("a.bin")).unwrap(), a_data);
    assert_eq!(fs::read(out.join("c.txt")).unwrap(), b"committed once");
    let names: Vec<String> = fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!names.iter().any(|n| n.starts_with("c (rev")), "{names:?}");
    assert!(
        !names.iter().any(|n| n.starts_with("b.bin")),
        "a blocked job published nothing: {names:?}"
    );

    // Cancel before the signature ends the job as canceled.
    let e = w.dir.path().join("e.bin");
    fs::write(&e, sample(2 * 1024 * 1024, "MARKER-daemon-e")).unwrap();
    assert_eq!(d.cli(&["pause"]).0, 0);
    let job_e = d.cli(&["upload", &s(&e), "/"]).1["job"].as_i64().unwrap();
    let (code, canceled) = d.cli(&["cancel", &job_e.to_string()]);
    if code == 0 {
        assert_eq!(d.cli(&["wait", &job_e.to_string(), "--timeout", "30"]).0, 4);
    } else {
        assert!(
            canceled["error"].as_str().unwrap().contains("signature"),
            "{canceled}"
        );
    }

    // Lock removes the keys: queuing needs an unlock.
    assert_eq!(d.cli(&["lock"]).0, 0);
    assert_ne!(d.cli(&["upload", &s(&a), "/"]).0, 0);
}
