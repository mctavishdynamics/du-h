//! Replication to a second target: a replica restores without the primary,
//! lag is visible, only covered history restores from a frozen mirror, and
//! a replicator that dies converges. Needs DRIVE_TEST_DATABASE_URL and
//! DRIVE_TEST_S3FS; see `common`.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use common::*;
use drive_protocol as wire;

fn coverage(w: &World, session: &drive_client::Session) -> wire::Coverage {
    device_store(w, session)
        .coverage(session.state.vault())
        .expect("coverage")
}

fn target<'a>(c: &'a wire::Coverage, id: &str) -> &'a wire::TargetCoverage {
    c.targets.iter().find(|t| t.target_id == id).unwrap()
}

/// Waits until the target covers the visible head.
fn wait_covered(w: &World, session: &drive_client::Session, id: &str) -> wire::Coverage {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let c = coverage(w, session);
        let t = target(&c, id);
        if t.covered == c.head && t.pending_objects == 0 {
            return c;
        }
        assert!(
            Instant::now() < deadline,
            "the replica did not catch up: {t:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn set_writable(dir: &Path, writable: bool) {
    let mode = if writable { 0o755 } else { 0o555 };
    for entry in walk_dirs(dir) {
        fs::set_permissions(&entry, fs::Permissions::from_mode(mode)).unwrap();
    }
}

fn walk_dirs(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![dir.to_path_buf()];
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_type().unwrap().is_dir() {
                out.extend(walk_dirs(&e.path()));
            }
        }
    }
    out
}

/// Restores from the given S3 source alone and returns the output folder
/// and the reader's report.
fn restore_from_s3(
    w: &World,
    s3: &S3Server,
    kit: &drive_archive::kit::Kit,
    source: &str,
) -> (std::path::PathBuf, String) {
    let kit_path = w
        .dir
        .path()
        .join(format!("kit-{}", drive_archive::Id::random().hex()));
    fs::write(&kit_path, kit.render(None, None)).unwrap();
    let out = w
        .dir
        .path()
        .join(format!("restore-{}", drive_archive::Id::random().hex()));
    let mut cmd = Command::new(reader());
    cmd.arg("restore")
        .arg("--key-file")
        .arg(&kit_path)
        .arg("--source")
        .arg(source)
        .arg("--output")
        .arg(&out);
    s3.reader(&mut cmd);
    let result = cmd.output().unwrap();
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.status.success(), "the reader failed: {report}");
    (out, report)
}

#[test]
fn a_replica_restores_without_the_primary() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        eprintln!("skipped: DRIVE_TEST_S3FS is not set");
        return;
    };
    let Some(w) = World::with_targets(&s3.target("s3-replica", "replica", "drive/root", true))
    else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut session, kit, _vault) = new_vault(&w);
    let big = sample(3 * 1024 * 1024 + 777, "PLAINTEXT-MARKER-replica");
    add_file(&mut session, "big secret.bin", &big);
    session.mkdir("/Holiday folder").expect("mkdir");
    add_file(&mut session, "note.txt", b"a short note");

    let c = wait_covered(&w, &session, "s3-replica");
    assert_eq!(c.head, session.head().0);
    let primary = target(&c, "local-1");
    assert_eq!(primary.role, "primary");
    assert_eq!(primary.covered, c.head);
    let replica = target(&c, "s3-replica");
    assert_eq!(replica.role, "replica");
    assert_eq!(replica.kind, "s3");
    assert!(replica.provisional, "only a client confirms a replica");
    assert!(replica.confirmed.is_none());

    // No plaintext and no name reached the replica.
    let stored = every_stored_byte(&s3.root);
    assert!(!contains(&stored, b"PLAINTEXT-MARKER-replica"));
    assert!(!contains(&stored, b"big secret"));
    assert!(!contains(&stored, b"Holiday folder"));

    // The whole primary location is gone; the replica restores alone.
    fs::remove_dir_all(&w.target).unwrap();
    let (out, report) = restore_from_s3(&w, &s3, &kit, "s3://replica/drive/root");
    assert_eq!(fs::read(out.join("big secret.bin")).unwrap(), big);
    assert_eq!(fs::read(out.join("note.txt")).unwrap(), b"a short note");
    assert!(out.join("Holiday folder").is_dir());
    assert!(
        report.contains("freshness unverified") || report.contains("latest visible"),
        "{report}"
    );

    // A confirmation names a visible revision, or it is refused.
    let dev = device_store(&w, &session);
    let (n, d) = session.head();
    let bad = dev.confirm_coverage(
        session.state.vault(),
        &wire::ConfirmCoverage {
            target_id: "s3-replica".into(),
            number: n,
            digest: hex::encode([7u8; 32]),
            sampled: 1,
        },
    );
    assert!(bad.is_err());
    let after = dev
        .confirm_coverage(
            session.state.vault(),
            &wire::ConfirmCoverage {
                target_id: "s3-replica".into(),
                number: n,
                digest: d.hex(),
                sampled: 3,
            },
        )
        .unwrap();
    let replica = target(&after, "s3-replica");
    assert!(!replica.provisional);
    assert_eq!(replica.confirmed.as_ref().unwrap().number, n);
}

#[test]
fn a_frozen_mirror_restores_only_covered_history_and_converges() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        eprintln!("skipped: DRIVE_TEST_S3FS is not set");
        return;
    };
    let Some(mut w) = World::with_targets(&s3.target("mirror", "mirror", "", true)) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut session, kit, _vault) = new_vault(&w);
    add_file(&mut session, "covered.txt", b"covered by the mirror");
    let c = wait_covered(&w, &session, "mirror");
    let covered = c.head;

    // Freeze the mirror and keep uploading: publication does not wait for
    // a replica, and the lag shows.
    let bucket = s3.root.join("mirror");
    set_writable(&bucket, false);
    let later = sample(2 * 1024 * 1024 + 5, "later");
    add_file(&mut session, "later.bin", &later);
    let deadline = Instant::now() + Duration::from_secs(30);
    let lagging = loop {
        let c = coverage(&w, &session);
        let t = target(&c, "mirror").clone();
        if t.last_error.is_some() {
            break t;
        }
        assert!(Instant::now() < deadline, "no replication error: {t:?}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(lagging.covered, covered);
    assert!(lagging.lag >= 1);
    assert!(lagging.pending_objects >= 2);
    assert!(lagging.pending_bytes > 2 * 1024 * 1024);

    // Only the covered history restores from the mirror alone.
    let (out, report) = restore_from_s3(&w, &s3, &kit, "s3://mirror");
    assert!(out.join("covered.txt").exists());
    assert!(!out.join("later.bin").exists());
    assert!(
        report.contains(&format!("revision {covered}")),
        "the reader names the covered revision: {report}"
    );

    // The replicator dies after a write; after a restart it converges.
    set_writable(&bucket, true);
    w.service.restart("after-replica-write");
    assert_eq!(w.service.expect_exit(), 86);
    w.service.restart("");
    w.service.wait_ready();
    wait_covered(&w, &session, "mirror");
    let (out, _) = restore_from_s3(&w, &s3, &kit, "s3://mirror");
    assert_eq!(fs::read(out.join("later.bin")).unwrap(), later);
}
