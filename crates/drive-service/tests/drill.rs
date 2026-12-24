//! The recovery drill of the independence milestone (RecoveryDrill and
//! acceptance scenarios R01 and R03): a vault on an S3 primary with an S3
//! replica, a multi-segment file, a renamed parent folder, an interrupted
//! replacement that completes, a trashed file and a snapshot. Then the
//! service, its database, the identity provider and every enrolled device
//! are destroyed. With the reader, the kit and read-only S3 credentials
//! alone, every retained path and version restores with exact bytes: from
//! the primary, with a damaged segment repaired by the replica, and from
//! the replica alone once the whole primary bucket is gone.
//!
//! Needs DRIVE_TEST_DATABASE_URL and DRIVE_TEST_S3FS; see `common`.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use common::*;

fn s(p: &Path) -> String {
    p.display().to_string()
}

/// Every regular file below `root`, by relative path, except the restore
/// journal.
fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            let rel = p.strip_prefix(root).unwrap().display().to_string();
            if rel == ".drive-restore" {
                continue;
            }
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                out.insert(rel, fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// The only inputs of the drill: the reader binary, the kit and a
/// credential profile, in a folder of their own. The reader runs with an
/// empty environment apart from the credential file.
struct Drill {
    dir: PathBuf,
    reader: PathBuf,
    kit: PathBuf,
    creds: PathBuf,
    endpoint: String,
}

impl Drill {
    fn run(&self, args: &[&str]) -> (i32, String) {
        let out = Command::new(&self.reader)
            .args(args)
            .arg("--key-file")
            .arg(&self.kit)
            .arg("--endpoint")
            .arg(&self.endpoint)
            .arg("--profile")
            .arg("drill")
            .env_clear()
            .env("HOME", &self.dir)
            .env("AWS_SHARED_CREDENTIALS_FILE", &self.creds)
            .env("AWS_CONFIG_FILE", self.dir.join("no-config"))
            .current_dir(&self.dir)
            .output()
            .unwrap();
        (
            out.status.code().unwrap_or(-1),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    }

    fn restore(&self, sources: &[&str], name: &str) -> (BTreeMap<String, Vec<u8>>, String) {
        let out = self.dir.join(name);
        let mut args = vec!["restore", "--include-trash"];
        for src in sources {
            args.push("--source");
            args.push(src);
        }
        let out_s = s(&out);
        args.extend(["--output", &out_s]);
        let (code, report) = self.run(&args);
        assert_eq!(code, 0, "the restore failed: {report}");
        (tree(&out), report)
    }
}

#[test]
fn operator_loss_drill() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let targets = format!(
        "{}{}",
        s3.target("primary", "drive-primary", "vault", false),
        s3.target("backup", "drive-backup", "", true)
    );
    let primary_root = s3.root.join("drive-primary/vault");
    let Some(mut w) = World::custom(&targets, primary_root.clone()) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };

    // -- The device and its vault -------------------------------------------------
    let bin = workspace_bin("drive-daemon", "drive");
    let home = w.dir.path().join("device");
    let token = w.dir.path().join("token");
    let pass = w.dir.path().join("passphrase");
    let drill_dir = tmp.path().join("drill");
    fs::create_dir_all(&drill_dir).unwrap();
    let kit = drill_dir.join("vault.kit");
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "correct horse battery staple\n").unwrap();
    let mut d = DaemonProc::spawn(&bin, &home, "");
    let (code, r) = d.cli(&[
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
    assert_eq!(code, 0, "{r}");
    let ok = |d: &DaemonProc, args: &[&str]| {
        let (code, r) = d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    };
    let upload = |d: &DaemonProc, file: &Path, dest: &str| {
        let job = ok(d, &["upload", &s(file), dest])["job"].as_i64().unwrap();
        ok(d, &["wait", &job.to_string(), "--timeout", "120"]);
    };

    // A multi-segment file and a note in a folder, then the folder renamed.
    ok(&d, &["mkdir", "/Projects"]);
    let work = w.dir.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let big = work.join("big.bin");
    let v1 = sample(5 * 1024 * 1024 + 4321, "DRILL-PLAINTEXT-v1");
    fs::write(&big, &v1).unwrap();
    upload(&d, &big, "/Projects");
    // A segment of the first version, for the damage below. The largest
    // object after the drill would not do: the interrupted replacement may
    // leave staged segments that no version references.
    let v1_segment = {
        let objects = primary_root.join("archive/objects");
        let vault_dir = fs::read_dir(&objects)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::read_dir(&vault_dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .max_by_key(|p| fs::metadata(p).unwrap().len())
            .unwrap()
    };
    let v1_revision = ok(&d, &["status"])["head"].as_u64().unwrap();
    let note = work.join("notes.txt");
    fs::write(&note, b"drill notes\n").unwrap();
    upload(&d, &note, "/Projects");
    ok(&d, &["rename", "/Projects", "Projects 2026"]);

    // A replacement that is interrupted after two segments, then completes.
    let v2 = sample(4 * 1024 * 1024 + 99, "DRILL-PLAINTEXT-v2");
    fs::write(&big, &v2).unwrap();
    d.restart("after-receipts=2");
    ok(&d, &["unlock", "--passphrase-file", &s(&pass)]);
    let job = ok(
        &d,
        &[
            "upload",
            &s(&big),
            "/Projects 2026",
            "--on-collision",
            "version",
        ],
    )["job"]
        .as_i64()
        .unwrap();
    assert_eq!(d.expect_exit(), 87, "the daemon stops after two receipts");
    d.restart("");
    ok(&d, &["unlock", "--passphrase-file", &s(&pass)]);
    ok(&d, &["wait", &job.to_string(), "--timeout", "120"]);

    // A trashed file and a snapshot of the head.
    let old = work.join("old.txt");
    fs::write(&old, b"kept in the trash\n").unwrap();
    upload(&d, &old, "/");
    ok(&d, &["trash", "/old.txt"]);
    let snap = ok(&d, &["snapshot"]);
    let head = ok(&d, &["status"])["head"].as_u64().unwrap();
    assert_eq!(snap["revision"].as_u64(), Some(head));
    let listing = ok(&d, &["ls", "/Projects 2026"]);
    assert_eq!(listing["entries"].as_array().unwrap().len(), 2, "{listing}");

    // The owner's independent read path to the replica confirms coverage.
    let env = [
        ("AWS_SHARED_CREDENTIALS_FILE", s3.credentials.as_path()),
        ("AWS_CONFIG_FILE", Path::new("/nonexistent")),
    ];
    let (code, r) = d.cli_env(
        &[
            "access",
            "add",
            "backup",
            "--source",
            "s3://drive-backup",
            "--endpoint",
            &s3.endpoint,
            "--profile",
            "drill",
        ],
        &env,
    );
    assert_eq!(code, 0, "{r}");
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let (code, r) = d.cli(&["access", "check", "backup"]);
        let c = &r["checks"][0]["lastCheck"];
        if code == 0 && c["covered"].as_u64() == Some(head) {
            assert_eq!(c["confirmedTarget"], "backup", "{c}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the backup never covered the head: {r}"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(
        ok(&d, &["status"])["independent"]["covered"].as_u64(),
        Some(head)
    );

    // No plaintext and no name reached either bucket.
    let stored = every_stored_byte(&s3.root);
    for marker in [
        &b"DRILL-PLAINTEXT"[..],
        b"drill notes",
        b"Projects",
        b"big.bin",
        b"old.txt",
    ] {
        assert!(
            !contains(&stored, marker),
            "{:?} is in storage",
            String::from_utf8_lossy(marker)
        );
    }

    // -- Operator loss ------------------------------------------------------------
    // The service, PostgreSQL, the identity provider, the account session,
    // the unlock passphrase and the only enrolled device are gone.
    drop(d);
    w.destroy_service_state();
    drop(w);
    assert!(!home.exists());
    let reader_bin = drill_dir.join("drive-recover");
    fs::copy(reader(), &reader_bin).unwrap();
    let creds = drill_dir.join("read-only-credentials");
    fs::copy(&s3.credentials, &creds).unwrap();
    let drill = Drill {
        dir: drill_dir.clone(),
        reader: reader_bin,
        kit,
        creds,
        endpoint: s3.endpoint.clone(),
    };
    let primary = "s3://drive-primary/vault";
    let backup = "s3://drive-backup";

    // Discover and authenticate: the history, the snapshot and the limit of
    // what can be claimed without a witness.
    let (code, report) = drill.run(&["inspect", "--source", primary, "--source", backup]);
    assert_eq!(code, 0, "{report}");
    assert!(report.contains(&format!("head {head}")), "{report}");
    assert!(
        report.contains(&format!("snapshot of revision {head} matches the replay")),
        "{report}"
    );
    assert!(report.contains("freshness unverified"), "{report}");
    assert!(report.contains("s3://drive-backup: "), "{report}");

    // List from the catalog alone, then verify every byte.
    let (code, listing) = drill.run(&["list", "--source", primary]);
    assert_eq!(code, 0, "{listing}");
    assert!(listing.contains("Projects 2026"), "{listing}");
    let (code, report) = drill.run(&["verify", "--full", "--source", primary]);
    assert_eq!(code, 0, "{report}");

    // Restore every retained path and version.
    let base = format!("Projects 2026/big (rev {v1_revision}).bin");
    let expect = |files: &BTreeMap<String, Vec<u8>>| {
        assert_eq!(
            files.get("Projects 2026/big.bin"),
            Some(&v2),
            "{:?}",
            files.keys()
        );
        assert_eq!(files.get(&base), Some(&v1), "{:?}", files.keys());
        assert_eq!(files["Projects 2026/notes.txt"], b"drill notes\n");
        assert_eq!(files["Restored trash/old.txt"], b"kept in the trash\n");
    };
    let (files, _) = drill.restore(&[primary], "restore-primary");
    expect(&files);

    // A damaged segment in the primary: the replica's copy repairs it.
    let victim = &v1_segment;
    let mut bytes = fs::read(victim).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xa5;
    fs::write(victim, bytes).unwrap();
    let (code, report) = drill.run(&["verify", "--full", "--source", primary]);
    assert_ne!(
        code, 0,
        "a damaged segment fails verification of the primary alone: {report}"
    );
    let (files, _) = drill.restore(&[primary, backup], "restore-repaired");
    expect(&files);

    // The whole primary bucket is gone: the replica restores alone.
    fs::remove_dir_all(s3.root.join("drive-primary")).unwrap();
    let (code, report) = drill.run(&["inspect", "--source", backup]);
    assert_eq!(code, 0, "{report}");
    assert!(report.contains("freshness unverified"), "{report}");
    assert!(
        report.contains(&format!("snapshot of revision {head} matches the replay")),
        "the replica holds the snapshot too: {report}"
    );
    let (files, _) = drill.restore(&[backup], "restore-backup");
    expect(&files);
}
