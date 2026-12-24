//! The independent access check of the daemon: a read path that does not go
//! through the service verifies a replica, confirms its coverage to the
//! service, and fails on a damaged object. Needs DRIVE_TEST_DATABASE_URL and
//! DRIVE_TEST_S3FS; see `common`.

mod common;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use common::*;

fn s(p: &Path) -> String {
    p.display().to_string()
}

#[test]
fn the_daemon_checks_an_independent_read_path() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let Some(w) = World::with_targets(&s3.target("s3-mirror", "mirror", "root", true)) else {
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
    let d = DaemonProc::spawn(&bin, &home, "");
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

    // The first kit and the first revision name the storage, not the
    // service, which is gone on the day that the kit is for.
    let hints = [
        w.target.display().to_string(),
        format!("s3://mirror/root at {}, region us-east-1", s3.endpoint),
    ];
    let text = fs::read_to_string(&kit).unwrap();
    assert!(!text.contains(&w.service.url), "{text}");
    let Ok(drive_archive::kit::KitFile::Open(first)) = drive_archive::kit::Kit::parse(&text) else {
        panic!("the kit does not open");
    };
    assert_eq!(first.location_hints, hints);
    let reader = workspace_bin("drive-recover", "drive-recover");
    let inspect = |source: &str| {
        let out = std::process::Command::new(&reader)
            .args(["inspect", "--key-file", &s(&kit), "--source", source])
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    let (code, shown) = inspect(&hints[0]);
    assert_eq!(code, Some(0), "{shown}");
    let elsewhere = w.dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let (code, wrong) = inspect(&s(&elsewhere));
    assert_eq!(code, Some(20), "{wrong}");
    for hint in &hints {
        assert!(text.contains(hint), "{text}");
        assert!(shown.contains(&format!("location in the kit: {hint}")));
        assert!(shown.contains(&format!("storage root of the catalog: {hint}")));
        assert!(wrong.contains(&format!("location in the kit: {hint}")));
    }

    // Without a read path, recovery depends on the service.
    let (_, status) = d.cli(&["status"]);
    assert!(status["independent"]["covered"].is_null(), "{status}");

    // A test of the kit then says that it read through the service only.
    let test_kit = || d.cli(&["test-kit", &s(&kit)]);
    let (code, r) = test_kit();
    assert_eq!((code, &r["recoveryRead"]), (0, &"service".into()), "{r}");
    let weaker = "The kit opens this vault. Storage was not read independently yet.";
    assert_eq!(r["note"], weaker);

    let a = w.dir.path().join("a.bin");
    fs::write(&a, sample(3 * 1024 * 1024 + 99, "MARKER-independent")).unwrap();
    let job = d.cli(&["upload", &s(&a), "/"]).1["job"].as_i64().unwrap();
    assert_eq!(d.cli(&["wait", &job.to_string(), "--timeout", "120"]).0, 0);
    let head = d.cli(&["status"]).1["head"].as_u64().unwrap();

    // The read path goes straight to the bucket with its own credentials.
    let env = [
        ("AWS_SHARED_CREDENTIALS_FILE", s3.credentials.as_path()),
        ("AWS_CONFIG_FILE", Path::new("/nonexistent")),
    ];
    let (code, added) = d.cli_env(
        &[
            "access",
            "add",
            "mirror",
            "--source",
            "s3://mirror/root",
            "--endpoint",
            &s3.endpoint,
            "--profile",
            "drill",
        ],
        &env,
    );
    assert_eq!(code, 0, "{added}");
    let check = until_ok("the mirror covers the head", || {
        let (code, r) = d.cli(&["access", "check", "mirror"]);
        let c = r["checks"][0]["lastCheck"].clone();
        if code == 0 && c["covered"].as_u64() == Some(head) {
            Ok(c)
        } else {
            Err(r)
        }
    });
    assert_eq!(check["passed"], true);
    // The four segments of the file, and the probe of the kit test.
    assert_eq!(check["sampled"], 5, "{check}");
    assert_eq!(check["confirmedTarget"], "s3-mirror", "{check}");
    let (_, status) = d.cli(&["status"]);
    assert_eq!(
        status["independent"]["covered"].as_u64(),
        Some(head),
        "{status}"
    );
    assert_eq!(status["independent"]["path"], "mirror");

    // With the read path, the kit alone restores from the storage.
    let (code, r) = test_kit();
    assert_eq!(
        (code, &r["recoveryRead"]),
        (0, &"independent".into()),
        "{r}"
    );
    assert!(r["note"].as_str().unwrap().contains("Recovery is ready"));
    // The service still works, but the root has no bootstrap.
    let bootstrap = s3.root.join("mirror/root/archive/bootstrap");
    let aside = s3.root.join("aside");
    fs::rename(&bootstrap, &aside).unwrap();
    let (code, r) = test_kit();
    assert_ne!(code, 0, "{r}");
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .contains("not the storage at mirror"),
        "{r}"
    );
    fs::rename(&aside, &bootstrap).unwrap();
    let (code, r) = test_kit();
    assert_eq!(
        (code, &r["recoveryRead"]),
        (0, &"independent".into()),
        "{r}"
    );

    // The keystore holds the credentials; nothing else on disk does.
    let mut on_disk = Vec::new();
    for e in walk(&home) {
        on_disk.extend(fs::read(e).unwrap_or_default());
    }
    assert!(!contains(&on_disk, S3_SECRET.as_bytes()));

    // A local copy of the primary root is also a read path.
    let (code, r) = d.cli(&["access", "add", "copy", "--source", &s(&w.target)]);
    assert_eq!(code, 0, "{r}");
    let (code, r) = d.cli(&["access", "check", "copy"]);
    assert_eq!(code, 0, "{r}");
    assert_eq!(
        r["checks"][0]["lastCheck"]["confirmedTarget"], "local-1",
        "{r}"
    );

    // One damaged object in the mirror fails its check.
    let objects = s3.root.join("mirror/root/archive/objects");
    let vault_dir = fs::read_dir(&objects)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let victim = fs::read_dir(&vault_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut bytes = fs::read(&victim).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0x55;
    fs::write(&victim, bytes).unwrap();
    let (code, r) = d.cli(&["access", "check", "mirror"]);
    assert_eq!(code, 3, "{r}");
    let c = &r["checks"][0]["lastCheck"];
    assert_eq!(c["passed"], false);
    assert_eq!(c["damaged"].as_array().unwrap().len(), 1, "{c}");
    // The copy still passes, so the device stays independently recoverable.
    let (_, status) = d.cli(&["status"]);
    assert_eq!(status["independent"]["path"], "copy", "{status}");
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

/// A storage that takes the connection and answers only after ten seconds
/// holds up nothing else of the daemon.
#[test]
fn a_silent_read_path_holds_up_nothing_else() {
    let Some(w) = World::configured("", "") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let (token, pass) = (w.dir.path().join("token"), w.dir.path().join("pass"));
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "correct horse battery staple\n").unwrap();
    let d = DaemonProc::spawn(&bin, &w.dir.path().join("device"), "");
    let ok = |args: &[&str]| {
        let (code, r) = d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    };
    ok(&[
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
    ok(&["mkdir", "/Holiday"]);
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", silent.local_addr().unwrap());
    let (asked, seen) = std::sync::mpsc::channel();
    let quiet = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let now = quiet.clone();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for mut c in silent.incoming().flatten() {
            // Adding the path lists the storage once; only then it is silent.
            if !now.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = c.read(&mut [0; 4096]);
                let body = "<?xml version=\"1.0\"?><ListBucketResult><Name>bucket</Name><Prefix>files/archive/</Prefix><KeyCount>1</KeyCount><MaxKeys>1</MaxKeys><IsTruncated>false</IsTruncated><Contents><Key>files/archive/x</Key><Size>1</Size></Contents></ListBucketResult>";
                let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                continue;
            }
            let _ = asked.send(());
            std::thread::spawn(move || {
                lasts(Duration::from_secs(10));
                drop(c);
            });
        }
    });
    let keys = w.dir.path().join("keys");
    fs::write(
        &keys,
        "[default]\naws_access_key_id = a\naws_secret_access_key = b\n",
    )
    .unwrap();
    let env = [
        ("AWS_SHARED_CREDENTIALS_FILE", keys.as_path()),
        ("AWS_CONFIG_FILE", Path::new("/nonexistent")),
    ];
    let add = [
        "access",
        "add",
        "silent",
        "--source",
        "s3://bucket/files",
        "--endpoint",
        &address,
    ];
    let (code, r) = d.cli_env(&add, &env);
    assert_eq!(code, 0, "{r}");
    quiet.store(true, std::sync::atomic::Ordering::SeqCst);
    std::thread::scope(|t| {
        let check = t.spawn(|| d.cli(&["access", "check", "silent"]));
        seen.recv_timeout(Duration::from_secs(10)).unwrap();
        for args in [&["status"][..], &["ls", "/"], &["ls", "/Holiday"]] {
            let start = Instant::now();
            ok(args);
            let time = start.elapsed();
            assert!(time < Duration::from_millis(200), "{args:?} took {time:?}");
        }
        assert!(!check.is_finished(), "the check has to be under way");
    });
}

/// Where the objects are spread, no read path alone claims the vault; all of
/// them together do, and only while they really have everything.
#[test]
fn read_paths_to_spread_storage_count_only_together() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let bucket = |id: &str| s3.target(id, id, "", id != "one") + "capacity_bytes = 1000000\n\n";
    let targets = [bucket("one"), bucket("two")].concat();
    let spread = "[placement]\nspread = true\ncopies = 1\n";
    let Some(mut w) = World::custom(&(targets + spread), s3.root.join("one")) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    w.service.stop();
    change_config(&w, "[limits]\n", "[limits]\ndisk_reserve_bytes = 1000\n");
    w.service.restart("");
    let bin = workspace_bin("drive-daemon", "drive");
    let (token, pass) = (w.dir.path().join("token"), w.dir.path().join("pass"));
    let kit = w.dir.path().join("vault.kit");
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "correct horse battery staple\n").unwrap();
    let d = DaemonProc::spawn(&bin, &w.dir.path().join("device"), "");
    let ok = |args: &[&str]| {
        let (code, r) = d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    };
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
        "--label",
        "desktop",
    ]);
    for n in 0..3 {
        let file = w.dir.path().join(format!("{n}.bin"));
        fs::write(&file, sample(350_000, &format!("spread {n}"))).unwrap();
        let job = ok(&["upload", &s(&file), "/"])["job"].to_string();
        ok(&["wait", &job, "--timeout", "120"]);
    }
    let head = ok(&["status"])["head"].as_u64().unwrap();
    let covered = || ok(&["status"])["independent"]["covered"].as_u64();

    // With one path the test of the kit does not claim the storage.
    ok(&["access", "add", "two", "--source", &s(&s3.root.join("two"))]);
    let r = until_ok("the records are in the second bucket", || {
        let (_, r) = d.cli(&["access", "check"]);
        match r["checks"][0]["lastCheck"]["rootHead"].as_u64() == Some(head) {
            true => Ok(r),
            false => Err(r),
        }
    });
    assert!(r["together"].is_null(), "{r}");
    assert!(covered() < Some(head));
    let r = ok(&["test-kit", &s(&kit)]);
    assert_eq!(r["recoveryRead"], "service", "{r}");
    // The test wrote a file of its own.
    let head = ok(&["status"])["head"].as_u64().unwrap();

    ok(&["access", "add", "one", "--source", &s(&s3.root.join("one"))]);
    let r = until_ok("both have the last records", || {
        let (_, r) = d.cli(&["access", "check"]);
        match r["together"]["covered"].as_u64() == Some(head) {
            true => Ok(r),
            false => Err(r),
        }
    });
    for c in r["checks"].as_array().unwrap() {
        assert!(c["lastCheck"]["covered"].as_u64() < Some(head), "{r}");
    }
    assert_eq!(covered(), Some(head));
    let r = ok(&["test-kit", &s(&kit)]);
    assert_eq!(r["recoveryRead"], "independent", "{r}");

    // What was said of both does not outlive one of them.
    ok(&["access", "remove", "two"]);
    assert!(covered() < Some(head));
}
