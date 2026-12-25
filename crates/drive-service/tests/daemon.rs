//! The daemon and its CLI against the service; see `common`. Jobs survive
//! the death of the daemon at fault points, confirmed segments are never
//! sent again, and a source that changed blocks its job.

mod common;

use std::fs;
use std::path::Path;

use common::*;

fn journal_counts(home: &Path, job: i64) -> (u64, u64) {
    let conn = rusqlite::Connection::open(home.join("state/journal.sqlite")).unwrap();
    // A complete job keeps only how many bytes are safe.
    let confirmed: i64 = conn
        .query_row(
            "SELECT CASE state WHEN 'complete' THEN (done + 1048575) / 1048576 ELSE (SELECT \
             count(*) FROM segments WHERE job = ?1 AND confirmed = 1) END FROM jobs WHERE id = ?1",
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
        skip("DRIVE_TEST_DATABASE_URL is not set");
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
    // The file gets another time.
    lasts(std::time::Duration::from_millis(20));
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

fn job_state(d: &DaemonProc, job: i64) -> String {
    let (_, j) = d.cli(&["jobs"]);
    j["jobs"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["job"] == job))
        .and_then(|x| x["state"].as_str())
        .unwrap_or("")
        .to_string()
}

fn wait_state(d: &DaemonProc, job: i64, state: &str) {
    until_ok(&format!("job {job} is {state}"), || {
        let now = job_state(d, job);
        if now == state {
            Ok(())
        } else {
            Err(now)
        }
    });
}

#[test]
fn downloads_and_network_failures_converge_in_both_directions() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let home = w.dir.path().join("device");
    let token = w.dir.path().join("token");
    let pass = w.dir.path().join("passphrase");
    let kit = w.dir.path().join("vault.kit");
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "another passphrase\n").unwrap();
    let s = |p: &Path| p.display().to_string();
    let mut d = DaemonProc::spawn(&bin, &home, "");
    assert_eq!(
        d.cli(&[
            "create-vault",
            "--service",
            &w.service.url,
            "--token-file",
            &s(&token),
            "--passphrase-file",
            &s(&pass),
            "--kit-out",
            &s(&kit)
        ])
        .0,
        0
    );

    // Upload: the service dies right after its first receipt, so the reply
    // is lost. The job waits for the network and finishes after a restart.
    let a = w.dir.path().join("a.bin");
    let a_data = sample(4 * 1024 * 1024 + 777, "MARKER-net-a");
    fs::write(&a, &a_data).unwrap();
    w.service.restart("after-receipt");
    let job = d.cli(&["upload", &s(&a), "/"]).1["job"].as_i64().unwrap();
    assert_eq!(w.service.expect_exit(), 86);
    wait_state(&d, job, "waitingForNetwork");
    w.service.restart("");
    assert_eq!(d.cli(&["wait", &job.to_string(), "--timeout", "60"]).0, 0);

    // Download: the daemon dies after two durable ranges and resumes.
    let dl = w.dir.path().join("dl");
    fs::create_dir_all(&dl).unwrap();
    d.restart("after-receipts=2");
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 0);
    let job = d.cli(&["download", "/a.bin", &s(&dl)]).1["job"]
        .as_i64()
        .unwrap();
    assert_eq!(d.expect_exit(), 87);
    assert!(
        !dl.join("a.bin").exists(),
        "a partial file never looks complete"
    );
    d.restart("");
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 0);
    let (code, done) = d.cli(&["wait", &job.to_string(), "--timeout", "60"]);
    assert_eq!(code, 0, "{done}");
    assert_eq!(fs::read(dl.join("a.bin")).unwrap(), a_data);
    assert_eq!(
        fs::read_dir(&dl).unwrap().count(),
        1,
        "no partial file stays"
    );

    // Download while the service is down: the job waits and converges.
    let dl2 = w.dir.path().join("dl2");
    fs::create_dir_all(&dl2).unwrap();
    assert_eq!(d.cli(&["pause"]).0, 0);
    let job = d.cli(&["download", "/a.bin", &s(&dl2)]).1["job"]
        .as_i64()
        .unwrap();
    assert_eq!(d.cli(&["pause", &job.to_string()]).0, 0);
    w.service.stop();
    assert_eq!(d.cli(&["resume", &job.to_string()]).0, 0);
    wait_state(&d, job, "waitingForNetwork");
    w.service.restart("");
    assert_eq!(d.cli(&["wait", &job.to_string(), "--timeout", "60"]).0, 0);
    assert_eq!(fs::read(dl2.join("a.bin")).unwrap(), a_data);

    // A crash after the rename: the final file with the right digest
    // completes the job.
    let dl3 = w.dir.path().join("dl3");
    fs::create_dir_all(&dl3).unwrap();
    d.restart("after-rename");
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 0);
    let job = d.cli(&["download", "/a.bin", &s(&dl3)]).1["job"]
        .as_i64()
        .unwrap();
    assert_eq!(d.expect_exit(), 87);
    d.restart("");
    assert_eq!(d.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 0);
    assert_eq!(d.cli(&["wait", &job.to_string(), "--timeout", "60"]).0, 0);
    assert_eq!(fs::read(dl3.join("a.bin")).unwrap(), a_data);

    // An existing file with other content is never overwritten.
    let dl4 = w.dir.path().join("dl4");
    fs::create_dir_all(&dl4).unwrap();
    fs::write(dl4.join("a.bin"), b"the user's own file").unwrap();
    let job = d.cli(&["download", "/a.bin", &s(&dl4)]).1["job"]
        .as_i64()
        .unwrap();
    let (code, blocked) = d.cli(&["wait", &job.to_string(), "--timeout", "60"]);
    assert_eq!(code, 5, "{blocked}");
    assert!(
        blocked["reason"]
            .as_str()
            .unwrap()
            .contains("name collision"),
        "{blocked}"
    );
    assert_eq!(fs::read(dl4.join("a.bin")).unwrap(), b"the user's own file");

    // A disk that is not there is waited for.
    let objects = w.target.join(drive_archive::layout::OBJECTS_PREFIX);
    let vault = fs::read_dir(&objects)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let aside = w.dir.path().join("aside");
    fs::rename(&vault, &aside).unwrap();
    let dl5 = w.dir.path().join("dl5");
    fs::create_dir_all(&dl5).unwrap();
    let job = d.cli(&["download", "/a.bin", &s(&dl5)]).1["job"]
        .as_i64()
        .unwrap();
    wait_state(&d, job, "waitingForNetwork");
    fs::rename(&aside, &vault).unwrap();
    assert_eq!(d.cli(&["wait", &job.to_string(), "--timeout", "60"]).0, 0);
    assert_eq!(fs::read(dl5.join("a.bin")).unwrap(), a_data);

    // Data that is gone from every target ends the job, and says so.
    // The upload that was cut off after its receipt may have left objects
    // that no version names, so the test takes every full segment.
    for e in fs::read_dir(&vault).unwrap().map(|e| e.unwrap()) {
        if e.metadata().unwrap().len() > 1 << 20 {
            fs::remove_file(e.path()).unwrap();
        }
    }
    let dl6 = w.dir.path().join("dl6");
    fs::create_dir_all(&dl6).unwrap();
    let (code, r) = d.cli(&["download", "/a.bin", &s(&dl6), "--wait"]);
    assert_eq!(code, 3, "{r}");
    assert!(
        r["reason"]
            .as_str()
            .unwrap()
            .contains("missing on every storage target"),
        "{r}"
    );
    assert!(!dl6.join("a.bin").exists());
}

#[test]
fn two_devices_pair_through_the_cli() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let token = w.dir.path().join("token");
    let pass = w.dir.path().join("passphrase");
    let kit = w.dir.path().join("vault.kit");
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "pairing passphrase\n").unwrap();
    let s = |p: &Path| p.display().to_string();
    let owner = DaemonProc::spawn(&bin, &w.dir.path().join("owner"), "");
    let laptop = DaemonProc::spawn(&bin, &w.dir.path().join("laptop"), "");
    assert_eq!(
        owner
            .cli(&[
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
                "desktop"
            ])
            .0,
        0
    );
    let shared = w.dir.path().join("shared.txt");
    fs::write(&shared, b"written on the desktop").unwrap();
    assert_eq!(owner.cli(&["upload", &s(&shared), "/", "--wait"]).0, 0);

    let (code, asked) = laptop.cli(&[
        "pair",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--label",
        "laptop",
    ]);
    assert_eq!(code, 0, "{asked}");
    let request = asked["request"].as_str().unwrap().to_string();
    let shown = asked["fingerprint"].as_str().unwrap().to_string();
    let (_, pending) = owner.cli(&["pairings"]);
    assert_eq!(pending["pairings"][0]["request"], request.as_str());

    // A wrong code is refused; the right one approves.
    let (code, refused) = owner.cli(&[
        "approve",
        &request,
        "--code",
        "ZZZZZ ZZZZZ ZZZZZ ZZZZZ",
        "--label",
        "laptop",
        "--capabilities",
        "full",
    ]);
    assert_ne!(code, 0);
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("codes did not match"),
        "{refused}"
    );
    // It asked for full access, which a script gives only by its name.
    let approve = ["approve", &request, "--code", &shown, "--label", "laptop"];
    let (code, refused) = owner.cli(&approve);
    let why = refused["error"].as_str().unwrap();
    assert!(
        code != 0 && why.contains("full access") && why.contains("--capabilities"),
        "{why}"
    );
    let some = ["--capabilities", "read,contribute"];
    let (code, approved) = owner.cli(&[&approve[..], &some].concat());
    assert_eq!(code, 0, "{approved}");
    let (code, paired) = laptop.cli(&["pair-wait", "--timeout", "30"]);
    assert_eq!(code, 0, "{paired}");
    assert_eq!(paired["firstSight"], drive_client::pairing::FIRST_SIGHT);
    assert!(paired["head"].as_u64().unwrap() > 1, "{paired}");

    // The laptop downloads the owner's file and adds its own.
    let dl = w.dir.path().join("laptop-dl");
    fs::create_dir_all(&dl).unwrap();
    assert_eq!(
        laptop
            .cli(&["download", "/shared.txt", &s(&dl), "--wait"])
            .0,
        0
    );
    assert_eq!(
        fs::read(dl.join("shared.txt")).unwrap(),
        b"written on the desktop"
    );
    let mine = w.dir.path().join("laptop.txt");
    fs::write(&mine, b"written on the laptop").unwrap();
    assert_eq!(laptop.cli(&["upload", &s(&mine), "/", "--wait"]).0, 0);

    let (_, devices) = owner.cli(&["devices"]);
    let list = devices["devices"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    let laptop_id = list
        .iter()
        .find(|d| d["label"] == "laptop")
        .expect("the label decrypts on the owner device")["device"]
        .as_str()
        .unwrap()
        .to_string();

    // A third device stays.
    let tablet = DaemonProc::spawn(&bin, &w.dir.path().join("tablet"), "");
    let (code, asked) = tablet.cli(&[
        "pair",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--label",
        "tablet",
    ]);
    assert_eq!(code, 0, "{asked}");
    let request = asked["request"].as_str().unwrap();
    let shown = asked["fingerprint"].as_str().unwrap();
    let approve = ["approve", request, "--code", shown, "--label", "tablet"];
    assert_eq!(owner.cli(&[&approve[..], &some].concat()).0, 0);
    assert_eq!(tablet.cli(&["pair-wait", "--timeout", "30"]).0, 0);

    // A download of the laptop rests with some of its bytes on the disk.
    let big = w.dir.path().join("big.bin");
    fs::write(&big, sample(4 << 20, "big")).unwrap();
    assert_eq!(owner.cli(&["upload", &s(&big), "/", "--wait"]).0, 0);
    laptop.cli(&["ls", "/"]);
    assert_eq!(laptop.cli(&["limit", "--download", "500K"]).0, 0);
    let half = w.dir.path().join("laptop-half");
    fs::create_dir_all(&half).unwrap();
    until("a queued download", || {
        laptop.cli(&["download", "/big.bin", &s(&half)]).0 == 0
    });
    let left = |dir: &Path| fs::read_dir(dir).unwrap().count();
    until("a partial file", || left(&half) == 1);
    laptop.cli(&["pause"]);

    // After the revocation the laptop's next job is refused.
    assert_eq!(owner.cli(&["revoke", &laptop_id, "--yes"]).0, 0);
    let late = w.dir.path().join("late.txt");
    fs::write(&late, b"after the revocation").unwrap();
    let job = laptop.cli(&["upload", &s(&late), "/"]).1["job"].as_i64();
    if let Some(job) = job {
        let (code, _) = laptop.cli(&["wait", &job.to_string(), "--timeout", "30"]);
        assert_ne!(code, 0, "a revoked device published a version");
    }
    let out = restore_all(&w, &kit);
    assert_eq!(
        fs::read(out.join("laptop.txt")).unwrap(),
        b"written on the laptop"
    );
    assert!(!out.join("late.txt").exists());

    // The laptop reads its own removal in the signed history. Its keys and
    // jobs go; the file that it downloaded stays.
    let state = w.dir.path().join("laptop/state");
    until("the erasure", || {
        !state.join("keystore.sealed").exists() && !state.join("settings.json").exists()
    });
    until("the end of the partial file", || left(&half) == 0);
    let (_, status) = laptop.cli(&["status"]);
    assert!(status["vault"].is_null(), "{status}");
    assert_eq!(status["removed"], true);
    let jobs = laptop.cli(&["jobs"]).1;
    assert!(jobs["jobs"].as_array().unwrap().is_empty(), "{jobs}");
    assert!(dl.join("shared.txt").exists());
    assert_eq!(laptop.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 1);

    // The tablet follows to the new keys, and both write on.
    let after = w.dir.path().join("after.txt");
    fs::write(&after, b"after the removal").unwrap();
    assert_eq!(owner.cli(&["upload", &s(&after), "/", "--wait"]).0, 0);
    // This reads the history again.
    assert_eq!(tablet.cli(&["devices"]).0, 0);
    let (code, got) = tablet.cli(&["download", "/after.txt", &s(&dl), "--wait"]);
    assert_eq!(code, 0, "{got}");
    assert_eq!(
        fs::read(dl.join("after.txt")).unwrap(),
        b"after the removal"
    );
    assert_eq!(tablet.cli(&["status"]).1["removed"], false);

    // It can ask again, as a new device, and is one of the vault then.
    let (code, asked) = laptop.cli(&[
        "pair",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--label",
        "laptop",
    ]);
    assert_eq!(code, 0, "{asked}");
    let request = asked["request"].as_str().unwrap();
    let shown = asked["fingerprint"].as_str().unwrap();
    let approve = ["approve", request, "--code", shown, "--label", "laptop"];
    let full = ["--capabilities", "full"];
    assert_eq!(owner.cli(&[&approve[..], &full].concat()).0, 0);
    assert_eq!(laptop.cli(&["pair-wait", "--timeout", "30"]).0, 0);
    let (_, status) = laptop.cli(&["status"]);
    assert_eq!(status["removed"], false, "{status}");
    assert!(status["vault"].is_string());
}

/// A service that refuses a device without a removal in the signed history
/// is a refusal and nothing more: every key and job stays.
#[test]
fn the_word_of_the_service_erases_nothing() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let desk = Desk::new(&w);
    let file = desk.file("a.txt", b"mine");
    desk.ok(&["upload", &file, "/", "--wait"]);
    // The history as the service tells it lacks nothing but an account.
    w.sql("UPDATE vaults SET account = account || 'x'");
    // It keeps the accounts in memory, so it takes this in with a start.
    w.service.restart("");
    until_ok("the refusal", || match desk.d.cli(&["devices"]) {
        (1, r) if r["error"].as_str().unwrap().contains("nothing matches") => Ok(()),
        (_, r) => Err(r),
    });
    // It reads the history itself, and is refused there too.
    let r = desk.call(serde_json::json!({ "op": "refresh" }));
    assert!(r.is_err(), "{r:?}");
    desk.d.rounds("turn", 1);
    let status = desk.ok(&["status"]);
    assert!(status["vault"].is_string(), "{status}");
    assert_eq!(status["removed"], false);
    assert!(w.dir.path().join("device/state/keystore.sealed").exists());
    assert_eq!(desk.ok(&["jobs"])["jobs"].as_array().unwrap().len(), 1);
}

/// A service that shows an older history is a security warning, never a
/// network problem: while the device is open and after an unlock. The last
/// revision is gone from the database and from storage; a service takes
/// one that storage still holds in again (see `restored_database`).
#[test]
fn a_rolled_back_history_is_a_security_warning() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let (token, pass) = (w.dir.path().join("token"), w.dir.path().join("pass"));
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "rollback passphrase\n").unwrap();
    let s = |p: &Path| p.display().to_string();
    let d = DaemonProc::spawn(&bin, &w.dir.path().join("device"), "");
    let (code, r) = d.cli(&[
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
        "desktop",
    ]);
    assert_eq!(code, 0, "{r}");
    assert_eq!(d.cli(&["mkdir", "/Seen"]).0, 0);
    assert!(d.cli(&["status"]).1["securityWarning"].is_null());

    w.service.stop();
    w._rt.block_on(async {
        let pool = sqlx::PgPool::connect(&w.db).await.unwrap();
        sqlx::query("DELETE FROM reservations")
            .execute(&pool)
            .await
            .unwrap();
        let key: String = sqlx::query_scalar(
            "DELETE FROM revisions WHERE number = (SELECT max(number) FROM revisions) \
             RETURNING record_key",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        fs::remove_file(w.target.join(key)).unwrap();
    });
    w.service.restart("");
    w.service.wait_ready();
    let warned = || {
        d.cli(&["status"]).1["securityWarning"]
            .as_str()
            .is_some_and(|m| m.contains("rolled back"))
    };
    // A change reads the history first and is refused.
    assert_ne!(d.cli(&["mkdir", "/Later"]).0, 0);
    assert!(warned(), "{}", d.cli(&["status"]).1);
    d.cli(&["lock"]);
    d.cli(&["unlock", "--passphrase-file", &s(&pass)]);
    assert!(warned(), "{}", d.cli(&["status"]).1);

    // The owner gives up the lost end. The service takes the continuation,
    // and the vault takes changes again.
    let r = d.cli(&["history"]).1;
    assert_eq!(
        (&r["kind"], &r["owner"]),
        (&"lost".into(), &true.into()),
        "{r}"
    );
    let choice = &r["choices"][0];
    let keep = choice["keep"]["digest"].as_str().unwrap();
    assert_ne!(d.cli(&["history", "--keep", keep, "--confirm", "yes"]).0, 0);
    assert!(warned());
    let words = choice["confirm"].as_str().unwrap();
    let (code, r) = d.cli(&["history", "--keep", keep, "--confirm", words]);
    assert_eq!(code, 0, "{r}");
    assert!(!warned(), "{}", d.cli(&["status"]).1);
    assert_eq!(d.cli(&["mkdir", "/Later"]).0, 0);
    let listed = d.cli(&["ls", "/"]).1.to_string();
    assert!(
        listed.contains("Later") && !listed.contains("Seen"),
        "{listed}"
    );
    assert_eq!(d.cli(&["history"]).1["kind"], "none");
}

#[test]
fn a_purge_takes_the_item_of_the_trash_and_not_the_live_one() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let dir = w.dir.path().to_path_buf();
    let s = |p: &Path| p.display().to_string();
    let (token, pass) = (dir.join("token"), dir.join("pass"));
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "correct horse battery staple\n").unwrap();
    let d = DaemonProc::spawn(
        &workspace_bin("drive-daemon", "drive"),
        &dir.join("device"),
        "",
    );
    let kit = s(&dir.join("vault.kit"));
    let args = [
        ["--service", &w.service.url],
        ["--token-file", &s(&token)],
        ["--passphrase-file", &s(&pass)],
        ["--kit-out", &kit],
        ["--label", "desktop"],
    ];
    let mut create = vec!["create-vault"];
    create.extend(args.iter().flatten().copied());
    assert_eq!(d.cli(&create).0, 0);
    let a = dir.join("a.txt");
    let save = |d: &DaemonProc, data: &str| {
        fs::write(&a, data).unwrap();
        let job = d.cli(&["upload", &s(&a), "/"]).1["job"].as_i64().unwrap();
        assert_eq!(d.cli(&["wait", &job.to_string(), "--timeout", "60"]).0, 0);
    };
    save(&d, "old");
    assert_eq!(d.cli(&["trash", "/a.txt"]).0, 0);
    save(&d, "new");
    let (code, r) = d.cli(&["purge", "/a.txt", "--yes"]);
    assert_eq!(code, 0, "{r}");
    assert_eq!((&r["was"], &r["kind"]), (&"trash".into(), &"file".into()));
    let listed = |d: &DaemonProc| d.cli(&["ls", "/"]).1.to_string().contains("a.txt");
    assert!(listed(&d));
    // Nothing is left in the trash: the live file needs its own flag.
    let (code, r) = d.cli(&["purge", "/a.txt", "--yes"]);
    assert!(code != 0 && r.to_string().contains("--live"), "{r}");
    assert!(listed(&d));
    let (code, r) = d.cli(&["purge", "/a.txt", "--live", "--yes"]);
    assert_eq!((code, &r["was"]), (0, &"live".into()), "{r}");
    assert!(!listed(&d));

    // The kit is lost: the owner makes a new recovery key.
    fs::remove_file(&kit).unwrap();
    save(&d, "again");
    let new = s(&dir.join("new.kit"));
    assert_eq!(d.cli(&["recovery-key"]).1["step"], "none");
    let (code, r) = d.cli(&["recovery-key", "begin", "--out", &new]);
    assert_eq!(code, 0, "{r}");
    assert_eq!(d.cli(&["recovery-key"]).1["step"], "test");
    let (code, r) = d.cli(&["recovery-key", "finish", &new]);
    assert_eq!(code, 0, "{r}");
    let r = d.cli(&["recovery-key"]).1;
    assert_eq!((&r["step"], &r["outstanding"]), (&"none".into(), &0.into()));
    let kit = match drive_archive::kit::Kit::parse(&fs::read_to_string(&new).unwrap()).unwrap() {
        drive_archive::kit::KitFile::Open(k) => k,
        _ => panic!("protected"),
    };
    assert_eq!(restore_from_root(&w, &kit, "a.txt"), b"again");
}

/// The other tests use a cheap key derivation. With the real one, nothing
/// but an unlock may be slow, and looking at the vault writes nothing.
#[test]
fn the_daemon_is_quiet_and_quick_with_the_real_keystore() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let desk = Desk::with(&w, &[("DRIVE_TEST_KDF_LOG_N", "")]);
    let keystore = desk.d.home.join("state/keystore.sealed");
    let written = || fs::metadata(&keystore).unwrap().modified().unwrap();
    desk.ok(&["ls", "/"]);
    let before = written();
    let cpu = || {
        let stat = fs::read_to_string(format!("/proc/{}/stat", desk.d.child.id())).unwrap();
        let f: Vec<&str> = stat
            .rsplit(')')
            .next()
            .unwrap()
            .split_whitespace()
            .collect();
        // User and system time, in hundredths of a second.
        f[11].parse::<u64>().unwrap() + f[12].parse::<u64>().unwrap()
    };
    let used = cpu();
    for _ in 0..20 {
        desk.ok(&["status"]);
        lasts(std::time::Duration::from_millis(500));
    }
    assert!(
        cpu() - used < 100,
        "{} hundredths of a second",
        cpu() - used
    );
    desk.ok(&["ls", "/"]);
    assert_eq!(written(), before, "looking wrote the keystore");

    let used = cpu();
    for i in 0..10 {
        let f = desk.file(&format!("{i}.txt"), &[i; 100]);
        desk.ok(&["upload", &f, "/", "--wait"]);
    }
    // One derivation alone costs about a second.
    assert!(
        cpu() - used < 500,
        "{} hundredths of a second",
        cpu() - used
    );
}
