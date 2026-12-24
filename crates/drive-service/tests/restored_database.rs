//! A database restored from a backup is older than storage
//! (HistoryContinuation.serviceRestore, DatabaseOperations.restore). The
//! service takes in the missing revisions before it accepts a write: no
//! client sees a rollback, nothing is lost and the history does not fork.
//! Needs DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use common::*;
use serde_json::Value;

const MIB: usize = 1 << 20;

fn s(p: &Path) -> String {
    p.display().to_string()
}

#[test]
fn a_restored_service_continues_from_storage_without_a_fork_or_a_loss() {
    let Some(mut w) = World::configured("", "abandoned_staging_seconds = 2\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let at = |name: &str| w.dir.path().join(name);
    let (token, pass, kit, inbox) = (at("token"), at("pass"), at("kit"), at("in"));
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "a passphrase\n").unwrap();
    fs::create_dir(&inbox).unwrap();
    let files: Vec<_> = ["before", "during", "after", "later"]
        .map(|n| {
            let p = at(&format!("{n}.bin"));
            fs::write(&p, sample(if n == "during" { 4 * MIB } else { MIB + 7 }, n)).unwrap();
            p
        })
        .into();
    let d = DaemonProc::spawn(&workspace_bin("drive-daemon", "drive"), &at("device"), "");
    let ok = |args: &[&str]| -> Value {
        let (code, r) = d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    };
    let until = |what: &str, f: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(30);
        while !f() {
            assert!(Instant::now() < end, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let up = |p: &Path| ok(&["upload", &s(p), "/"])["job"].as_i64().unwrap();
    let wait = |job: i64| ok(&["wait", &job.to_string()]);
    ok(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--kit-out",
        &s(&kit),
    ]);
    wait(up(&files[0]));

    // The backup is taken in the middle of an upload.
    ok(&["limit", "--upload", "1M", "--workers", "1"]);
    let during = up(&files[1]);
    until("a part of the upload", &|| {
        let jobs = ok(&["jobs"]);
        let jobs = jobs["jobs"].as_array().unwrap();
        let j = jobs.iter().find(|j| j["job"] == during).unwrap();
        j["confirmedBytes"].as_u64() >= Some(2 * MIB as u64)
    });
    w.service.stop();
    w.back_up_database();
    w.service.restart("");
    ok(&["limit", "--upload", "none", "--workers", "4"]);

    // All of this is only in storage and in the lost database.
    wait(during);
    wait(up(&files[2]));
    ok(&["mkdir", "/New"]);
    ok(&["mv", "/before.bin", "/New"]);
    ok(&["snapshot"]);
    let head = ok(&["status"])["head"].as_u64().unwrap();

    w.service.stop();
    w.restore_database();
    // Unfinished uploads end at once from here on, as after a month.
    let mut config = fs::read_to_string(&w.service.config).unwrap();
    config += "paused_upload_grace_days = 0\n";
    fs::write(&w.service.config, config).unwrap();
    w.service.restart("");
    let log = fs::read_to_string(&w.service.log).unwrap();
    assert!(log.contains("only storage held"), "{log}");

    // The cleanup of staging runs several times over the taken in upload.
    std::thread::sleep(Duration::from_secs(5));
    wait(up(&files[3]));
    let now = ok(&["status"]);
    assert!(now["securityWarning"].is_null(), "{now}");
    assert_eq!(now["head"].as_u64(), Some(head + 1), "one line of history");
    for (path, file) in [
        ("/New/before.bin", &files[0]),
        ("/during.bin", &files[1]),
        ("/after.bin", &files[2]),
        ("/later.bin", &files[3]),
    ] {
        ok(&["download", path, &s(&inbox), "--wait"]);
        let got = fs::read(inbox.join(file.file_name().unwrap())).unwrap();
        assert!(got == fs::read(file).unwrap(), "{path} differs");
    }

    // Another start finds nothing to do, and the kit restores from storage.
    let lines = |log: &Path| fs::read_to_string(log).unwrap().lines().count();
    let before = lines(&w.service.log);
    w.service.stop();
    // With no grace at all, the upload of the kit test could end between two
    // of its steps.
    let config = fs::read_to_string(&w.service.config).unwrap();
    let config = config.replace(
        "paused_upload_grace_days = 0",
        "paused_upload_grace_days = 1",
    );
    fs::write(&w.service.config, config).unwrap();
    w.service.restart("");
    assert_eq!(lines(&w.service.log), before, "a quiet start");
    ok(&["test-kit", &s(&kit)]);
    // A renewed kit is another file with the same key and the present
    // storage; it never replaces a file.
    let renewed = kit.with_file_name("kit-renewed");
    ok(&["refresh-kit", &s(&kit), "--out", &s(&renewed)]);
    ok(&["test-kit", &s(&renewed)]);
    let open = |p: &Path| match drive_archive::kit::Kit::parse(&fs::read_to_string(p).unwrap()) {
        Ok(drive_archive::kit::KitFile::Open(k)) => k,
        _ => panic!("the kit does not open"),
    };
    let (old, new) = (open(&kit), open(&renewed));
    assert_eq!(
        old.recovery_identity.secret_bytes(),
        new.recovery_identity.secret_bytes()
    );
    assert_eq!(new.location_hints, vec![w.target.display().to_string()]);
    let (code, _) = d.cli(&["refresh-kit", &s(&kit), "--out", &s(&renewed)]);
    assert_ne!(code, 0, "nothing is overwritten");
}
