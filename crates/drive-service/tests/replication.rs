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
use drive_archive::Id;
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

/// Runs the check of one target as the owner does, with the service
/// stopped. Returns its exit code and what it said.
fn check_target(w: &World, id: &str) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_drive-service"))
        .arg("--config")
        .arg(&w.service.config)
        .args(["check-target", id])
        .env("RUST_LOG", "warn")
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

fn sql(w: &World, text: &str) {
    w._rt.block_on(async {
        let db = sqlx::PgPool::connect(&w.db).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(text.to_string()))
            .execute(&db)
            .await
            .unwrap();
    });
}

/// The stored files below a root, without the temporary ones.
fn files_below(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    for d in walk_dirs(root) {
        for f in fs::read_dir(&d).unwrap().flatten() {
            let name = f
                .path()
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();
            // Each target has a mark of its own.
            if f.file_type().unwrap().is_file()
                && name.starts_with("archive/")
                && name != "archive/target.json"
            {
                out.insert(name, fs::read(f.path()).unwrap());
            }
        }
    }
    out
}

/// Puts a derivative on the primary, as a worker's result is stored.
fn plant_derivative(w: &World, vault: Id, version: Id, bytes: &[u8]) -> String {
    let key = drive_archive::layout::new_sidecar_key(&vault, &version);
    let path = w.target.join(&key);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    sql(
        w,
        &format!(
            "INSERT INTO sidecars (vault_id, digest, source_version, record_key, signer_device, signer_key) \
             VALUES ('\\x{}', '\\x{}', '\\x{}', '{key}', '\\x00', '\\x00')",
            vault.hex(),
            drive_archive::Digest::of(bytes).hex(),
            version.hex()
        ),
    );
    key
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_check_repairs_a_target_and_a_replica_becomes_the_primary() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        eprintln!("skipped: DRIVE_TEST_S3FS is not set");
        return;
    };
    let Some(mut w) = World::with_targets(&s3.target("bucket", "bucket", "", true)) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut session, kit, vault) = new_vault(&w);
    let big = sample(3 * 1024 * 1024 + 99, "big");
    add_file(&mut session, "big.bin", &big);
    add_file(&mut session, "note.txt", b"before the move");
    let (kept, purged) = (Id::random(), Id::random());
    let kept_key = plant_derivative(&w, vault, kept, b"a preview that stays");
    let purged_key = plant_derivative(&w, vault, purged, b"a preview of a purged version");
    let bucket = s3.root.join("bucket");
    wait_covered(&w, &session, "bucket");
    wait_for("derivatives reach the replica", || {
        bucket.join(&kept_key).exists() && bucket.join(&purged_key).exists()
    });
    // A purge takes a derivative away from every target.
    device_store(&w, &session)
        .drop_derivatives(vault, &[purged])
        .unwrap();
    assert!(!w.target.join(&purged_key).exists());
    assert!(!bucket.join(&purged_key).exists());

    // Damage of three kinds on the replica is found and repaired.
    w.service.stop();
    let good = files_below(&w.target);
    assert_eq!(files_below(&bucket), good);
    let objects: Vec<&String> = good
        .keys()
        .filter(|k| k.starts_with("archive/objects/"))
        .collect();
    assert!(objects.len() >= 2);
    fs::remove_file(bucket.join(objects[0])).unwrap();
    let mut bytes = good[objects[1]].clone();
    bytes[0] ^= 1;
    fs::write(bucket.join(objects[1]), &bytes).unwrap();
    fs::write(bucket.join(&kept_key), b"short").unwrap();
    let (code, said) = check_target(&w, "bucket");
    assert_eq!(code, 0, "{said}");
    assert!(
        said.contains("1 copied, 2 repaired, 0 lost"),
        "the check said: {said}"
    );
    assert_eq!(files_below(&bucket), good);
    // A vault that is just being created is not stored yet, and not lost.
    sql(
        &w,
        "INSERT INTO vaults (vault_id, account, create_operation, bootstrap, bootstrap_digest) \
         SELECT decode(repeat('ab', 16), 'hex'), account, decode(repeat('ab', 16), 'hex'), \
           bootstrap, decode(repeat('ab', 32), 'hex') FROM vaults LIMIT 1",
    );
    let (_, said) = check_target(&w, "bucket");
    assert!(said.contains("0 copied, 0 repaired, 0 lost"), "{said}");
    sql(
        &w,
        "DELETE FROM replica_progress WHERE vault_id = decode(repeat('ab', 16), 'hex'); \
         DELETE FROM vaults WHERE vault_id = decode(repeat('ab', 16), 'hex')",
    );

    // What no target has is a loss, not a success, and nothing is touched.
    for root in [&w.target, &bucket] {
        fs::write(root.join(objects[1]), &bytes).unwrap();
    }
    let (code, said) = check_target(&w, "bucket");
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("1 lost"), "{said}");
    assert_eq!(fs::read(bucket.join(objects[1])).unwrap(), bytes);
    // While the other target cannot be read, nothing is called lost.
    let other = w.target.join(objects[1]);
    fs::set_permissions(&other, fs::Permissions::from_mode(0o000)).unwrap();
    let (code, said) = check_target(&w, "bucket");
    assert_eq!(code, 1, "{said}");
    assert!(said.contains(" 0 lost"), "{said}");
    assert!(said.contains("1 not readable"), "{said}");
    fs::set_permissions(&other, fs::Permissions::from_mode(0o644)).unwrap();
    for root in [&w.target, &bucket] {
        fs::write(root.join(objects[1]), &good[objects[1]]).unwrap();
    }
    assert_eq!(check_target(&w, "bucket").0, 0);
    assert_eq!(check_target(&w, "nowhere").0, 1);

    // The bucket becomes the primary, a second bucket its replica, and the
    // former primary leaves the configuration with its files untouched.
    let config = fs::read_to_string(&w.service.config).unwrap();
    let from = config.find("[[targets]]").unwrap();
    let to = config.find("\n[limits]").unwrap();
    fs::write(
        &w.service.config,
        format!(
            "{}{}\n{}{}",
            &config[..from],
            s3.target("bucket", "bucket", "", false),
            s3.target("second", "second", "", true),
            &config[to..]
        ),
    )
    .unwrap();
    w.service.restart("");
    add_file(&mut session, "after.txt", b"after the move");
    assert_eq!(
        files_below(&w.target),
        good,
        "the old files stay as they were"
    );
    let c = wait_covered(&w, &session, "second");
    assert_eq!(target(&c, "bucket").role, "primary");
    assert!(c.targets.iter().all(|t| t.target_id != "local-1"));
    let second = s3.root.join("second");
    wait_for("the second bucket has everything", || {
        files_below(&second) == files_below(&bucket)
    });

    // Without the old files, each bucket alone restores everything.
    fs::remove_dir_all(&w.target).unwrap();
    for source in ["s3://bucket", "s3://second"] {
        let (out, _) = restore_from_s3(&w, &s3, &kit, source);
        assert_eq!(fs::read(out.join("big.bin")).unwrap(), big);
        assert_eq!(fs::read(out.join("note.txt")).unwrap(), b"before the move");
        assert_eq!(fs::read(out.join("after.txt")).unwrap(), b"after the move");
    }
}

fn copy_target(id: &str, dir: &Path) -> String {
    format!(
        "[[targets]]\nkind = \"server-local\"\nid = \"{id}\"\nroot = \"{}\"\nreplica = true\n",
        dir.display()
    )
}

#[test]
fn an_emptied_target_is_not_filled_and_does_not_stop_the_other_checks() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = (tmp.path().join("first"), tmp.path().join("second"));
    let targets = format!(
        "{}\n{}",
        copy_target("first", &first),
        copy_target("second", &second)
    );
    let Some(mut w) = World::with_targets(&targets) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut session, _kit, _vault) = new_vault(&w);
    add_file(&mut session, "note.txt", b"a note");
    wait_covered(&w, &session, "first");
    wait_covered(&w, &session, "second");
    w.service.stop();
    sql(
        &w,
        "UPDATE target_checks SET finished_at = now() - interval '8 days'",
    );
    // The disk is not mounted: an empty folder is in its place.
    fs::rename(&first, tmp.path().join("aside")).unwrap();
    fs::create_dir(&first).unwrap();
    w.service.restart("");
    let fresh = |id: &str| {
        let q = format!(
            "SELECT finished_at > now() - interval '1 hour' FROM target_checks WHERE target_id = '{id}'"
        );
        query(&w, &q) == "true"
    };
    wait_for("the check of the second copy", || fresh("second"));
    assert!(!fresh("first"));
    assert!(fs::read_to_string(&w.service.log)
        .unwrap()
        .contains("is the disk mounted?"));
    assert!(files_below(&first).is_empty());
}

/// A bad sector and an object that cannot be opened never end a check.
#[test]
fn a_check_goes_on_past_an_object_that_cannot_be_read() {
    let tmp = tempfile::tempdir().unwrap();
    let copy = tmp.path().join("copy");
    let Some(mut w) = World::with_targets(&copy_target("copy", &copy)) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut session, _kit, _vault) = new_vault(&w);
    for i in 0..12 {
        add_file(&mut session, &format!("{i}.bin"), &sample(5000 + i, "x"));
    }
    wait_covered(&w, &session, "copy");
    w.service.stop();
    let good = files_below(&w.target);
    let objects: Vec<&String> = good
        .keys()
        .filter(|k| k.starts_with("archive/objects/"))
        .collect();
    fs::write(w.target.join(objects[0]), b"bad sector").unwrap();
    let shut = w.target.join(objects[1]);
    fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_drive-service"))
        .arg("--config")
        .arg(&w.service.config)
        .args(["check-target", "local-1"])
        .env("DRIVE_FAULT_POINTS", "bad-sectors")
        .output()
        .unwrap();
    fs::set_permissions(&shut, fs::Permissions::from_mode(0o644)).unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(
        said.contains(&format!("{} checked", good.len())),
        "{} items: {said}",
        good.len()
    );
    assert!(
        said.contains("1 repaired, 0 lost, 0 purged, 1 not readable"),
        "{said}"
    );
    assert_eq!(files_below(&w.target), good, "the bad sector is replaced");
    w.service.restart("");
    let c = coverage(&w, &session);
    assert_eq!(target(&c, "local-1").check.as_ref().unwrap().unreadable, 1);
}

/// A second recovery root that is away keeps new changes from being
/// visible, never the service from starting, and the change goes on when the
/// root is back, however often it failed.
#[test]
fn the_service_starts_without_its_second_root() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let second = copy_target("second", &root).replace("replica = true", "replica = false");
    let Some(mut w) = World::with_targets(&second) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut session, _kit, vault) = new_vault(&w);
    let data = sample(300_000, "read on");
    add_file(&mut session, "a.bin", &data);
    let aside = tmp.path().join("aside");
    fs::rename(&root, &aside).unwrap();
    // It is accepted, and waits for the root.
    let _ = session.mkdir("/waits");
    let dev = device_store(&w, &session);
    assert_eq!(dev.head(vault).unwrap().pending.len(), 1);
    // Back after days: the pause between tries has its limit.
    sql(
        &w,
        "UPDATE export_jobs SET attempts = 2000, last_error = NULL, lease_until = NULL",
    );
    let pause = "SELECT last_error IS NOT NULL AND lease_until > now() + interval '250 seconds' FROM export_jobs";
    wait_for("the next try", || query(&w, pause) == "true");

    w.service.stop();
    // The health of the deployment is bad, so only readiness tells.
    let mut child = Command::new(env!("CARGO_BIN_EXE_drive-service"))
        .arg("--config")
        .arg(&w.service.config)
        .spawn()
        .unwrap();
    let url = w.service.url.clone();
    wait_for("the service", || {
        ureq::get(&format!("{url}/readyz")).call().is_ok()
    });
    assert!(ureq::get(&format!("{url}/healthz")).call().is_err());
    assert_eq!(dev.head(vault).unwrap().pending.len(), 1);
    session.reload().unwrap();
    let a = session.resolve("/a.bin").unwrap();
    let version = session.catalog.nodes[&a].versions[0].clone();
    assert_eq!(session.read_version(&version).unwrap(), data);
    fs::rename(&aside, &root).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    w.service.restart("");
    wait_for("the change is visible", || {
        dev.head(vault).unwrap().pending.is_empty()
    });
}

/// A panic in a background loop is logged, and the loop goes on.
#[test]
fn a_loop_that_breaks_starts_again() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(mut w) = World::with_targets(&copy_target("copy", &tmp.path().join("copy"))) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut session, _kit, _vault) = new_vault(&w);
    wait_covered(&w, &session, "copy");
    w.service.restart("panic-in-replication");
    add_file(&mut session, "note.txt", b"a note");
    wait_covered(&w, &session, "copy");
    let log = fs::read_to_string(&w.service.log).unwrap();
    assert!(
        log.contains("\"replicate\" broke and starts again"),
        "{log}"
    );
}

/// The database has the signed records too, so one storage alone gets a
/// damaged one back.
#[test]
fn a_damaged_record_comes_back_from_the_database() {
    let Some(mut w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut session, _kit, _vault) = new_vault(&w);
    add_file(&mut session, "note.txt", b"a note");
    w.service.stop();
    let good = files_below(&w.target);
    let key = |table: &str| query(&w, &format!("SELECT max(record_key) FROM {table}"));
    for table in ["revisions", "manifests"] {
        fs::write(w.target.join(key(table)), b"damaged").unwrap();
    }
    let (code, said) = check_target(&w, "local-1");
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("2 repaired, 0 lost"), "{said}");
    assert_eq!(files_below(&w.target), good);
}
