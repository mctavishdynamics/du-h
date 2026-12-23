//! Maintenance: deletion plans and staging cleanup (GarbageCollection,
//! acceptance scenario R15 and GarbageCollectionRaceKeepsTheLastReferencedCopy).
//! Every plan runs as a dry run first; it executes only after the grace,
//! waits while a replica does not cover its revision, and turns stale when
//! a later revision names a planned object again, which halts all deletion
//! of the vault until the owner cancels it. Needs DRIVE_TEST_DATABASE_URL.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use common::*;
use drive_archive::crypto::Identity;
use drive_archive::model::{segment_object_bound, OpKind, Operation, Revision};
use drive_archive::{layout, Id};
use drive_client::{Session, Store};
use drive_protocol as wire;
use drive_protocol::plan::{DeletionPlan, Locator};

const LIMITS: &str = "deletion_grace_seconds = 3\nabandoned_staging_seconds = 2\n";

fn replica_target(dir: &Path) -> String {
    format!(
        "[[targets]]\nkind = \"server-local\"\nid = \"replica\"\nroot = \"{}\"\nreplica = true\n",
        dir.display()
    )
}

fn set_writable(dir: &Path, writable: bool) {
    let mode = if writable { 0o755 } else { 0o555 };
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        fs::set_permissions(&d, fs::Permissions::from_mode(mode)).unwrap();
        for e in fs::read_dir(&d).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            }
        }
    }
}

fn object_files(root: &Path, vault: Id) -> Vec<PathBuf> {
    let dir = root.join(layout::OBJECTS_PREFIX).join(vault.hex());
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    out.sort();
    out
}

/// Submits a plan for every object that only purged versions use, on
/// every target, at the session's head.
fn submit(dev: &drive_remote::RemoteStore, s: &Session, targets: &[&str]) -> wire::PlanInfo {
    let vault = s.state.vault();
    let dead = drive_daemon::maintenance::unreferenced(s);
    assert!(!dead.is_empty(), "nothing is unreferenced");
    let mut locators = Vec::new();
    for t in targets {
        for (object, seg) in &dead {
            locators.push(Locator {
                target_id: t.to_string(),
                key: layout::object_key(&vault, object),
                length: seg.ciphertext_length,
                digest: seg.ciphertext_digest,
            });
        }
    }
    let (number, digest) = s.head();
    let plan = DeletionPlan {
        vault_id: vault,
        plan_id: Id::random(),
        number,
        revision_digest: digest,
        signer_device: s.state.device(),
        created_at: clock(),
        reason: "purged versions".into(),
        locators,
    };
    let (bytes, sig) = plan.sign(&s.keys.device);
    dev.submit_plan(vault, &bytes, &sig).expect("submit plan")
}

fn plan_state(
    dev: &drive_remote::RemoteStore,
    vault: Id,
    plan: &str,
) -> (wire::PlanInfo, Option<String>) {
    let p = dev.plans(vault).unwrap();
    let info = p.plans.into_iter().find(|x| x.plan_id == plan).unwrap();
    (info, p.halted)
}

fn wait_state(
    dev: &drive_remote::RemoteStore,
    vault: Id,
    plan: &str,
    want: &str,
) -> wire::PlanInfo {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let (info, _) = plan_state(dev, vault, plan);
        if info.state == want {
            return info;
        }
        assert!(
            Instant::now() < deadline,
            "the plan never became {want}: {info:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn purge_version(
    s: &mut Session,
    path: &str,
    index: usize,
) -> drive_archive::catalog::VersionEntry {
    let id = s.resolve(path).unwrap();
    let v = s.catalog.nodes[&id].versions[index].clone();
    let mut op = Operation::new(OpKind::Purge, id);
    op.version_id = Some(v.version_id);
    s.commit(vec![op], &[]).unwrap();
    v
}

fn wait_replica(dev: &drive_remote::RemoteStore, vault: Id) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let c = dev.coverage(vault).unwrap();
        let t = c.targets.iter().find(|t| t.target_id == "replica").unwrap();
        if t.covered == c.head {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the replica did not catch up: {t:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn deletion_plans_run_dry_then_wait_then_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let replica = tmp.path().join("replica");
    let Some(w) = World::configured(&replica_target(&replica), LIMITS) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    let v1 = sample(1024 * 1024 + 500, "v1");
    add_file(&mut s, "a.bin", &v1);
    let a = s.resolve("/a.bin").unwrap();
    let v2 = sample(700_000, "v2");
    let staged = s
        .stage_bytes(&v2, 1_700_000_000_000_000_000, "a.bin")
        .unwrap();
    let mut op = Operation::new(OpKind::AddVersion, a);
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    s.commit(vec![op], &[staged]).unwrap();
    add_file(&mut s, "keep.txt", b"kept");
    wait_replica(&dev, vault);
    let before_primary = object_files(&w.target, vault).len();
    let before_replica = object_files(&replica, vault).len();
    assert_eq!(
        before_primary, 4,
        "two segments of v1, one of v2, one of keep.txt"
    );
    assert_eq!(before_replica, 4);

    // The replica lags: the plan waits for it even after the grace.
    set_writable(&replica, false);
    // A purge of v1, then a plan: its dry run names both copies of both
    // segments and deletes nothing yet.
    let purged = purge_version(&mut s, "/a.bin", 0);
    let info = submit(&dev, &s, &["local-1", "replica"]);
    assert_eq!(info.state, "pending");
    assert_eq!(info.report.delete.len(), 4, "{info:?}");
    assert!(info.report.keep.is_empty(), "{info:?}");
    assert!(info.report.stale.is_none());
    assert_eq!(
        object_files(&w.target, vault).len(),
        4,
        "a dry run deletes nothing"
    );
    std::thread::sleep(Duration::from_secs(5));
    let (waiting, _) = plan_state(&dev, vault, &info.plan_id);
    assert_eq!(waiting.state, "pending", "{waiting:?}");
    assert!(
        waiting
            .report
            .waiting
            .as_deref()
            .unwrap_or("")
            .contains("target replica"),
        "{waiting:?}"
    );
    assert_eq!(object_files(&w.target, vault).len(), 4);

    // Once the replica covers the plan's revision, the plan executes.
    set_writable(&replica, true);
    let done = wait_state(&dev, vault, &info.plan_id, "done");
    assert_eq!(done.deleted, 4);
    assert_eq!(object_files(&w.target, vault).len(), 2);
    assert_eq!(object_files(&replica, vault).len(), 2);

    // The head restores completely; the purged version is gone, and the
    // revision that still named it reports its objects as missing.
    assert_eq!(restore_from_root(&w, &kit, "a.bin"), v2);
    let kit_path = w.dir.path().join("kit");
    fs::write(&kit_path, kit.render(None, None)).unwrap();
    let out = Command::new(reader())
        .args([
            "restore",
            "--revision",
            &purged.revision.to_string(),
            "--key-file",
        ])
        .arg(&kit_path)
        .arg("--source")
        .arg(&w.target)
        .arg("--output")
        .arg(w.dir.path().join("old"))
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(20),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn a_reference_after_the_plan_makes_it_stale_and_halts_deletion() {
    let tmp = tempfile::tempdir().unwrap();
    let replica = tmp.path().join("replica");
    let Some(w) = World::configured(&replica_target(&replica), LIMITS) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "a.bin", &sample(300_000, "a1"));
    let a = s.resolve("/a.bin").unwrap();
    let staged = s
        .stage_bytes(&sample(200_000, "a2"), 1_700_000_000_000_000_000, "a.bin")
        .unwrap();
    let mut op = Operation::new(OpKind::AddVersion, a);
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    s.commit(vec![op], &[staged]).unwrap();
    add_file(&mut s, "b.bin", &sample(250_000, "b1"));
    wait_replica(&dev, vault);
    let old = purge_version(&mut s, "/a.bin", 0);
    let first = submit(&dev, &s, &["local-1", "replica"]);
    assert_eq!(first.state, "pending");

    // Before the grace ends, a later revision names the planned manifest
    // again: the plan turns stale and deletes nothing.
    // The reader skips this operation as a reused version identifier, but
    // the service sees only the header, which names the manifest again.
    let mut again = Operation::new(OpKind::AddVersion, a);
    again.version_id = Some(old.version_id);
    again.manifest_digest = Some(old.manifest_digest);
    // No client of this repository signs it, so it is made by hand here.
    let (n, head) = s.head();
    let r = dev.reserve(vault, n, head, &[old.version_id]).unwrap();
    let (key, device) = (&s.keys.device, s.state.device());
    let bytes = s.sign_revision(n, head, vec![again], &[], None, key, device);
    let mut rev = Revision::open(&bytes).unwrap().revision;
    rev.reservation_id = r.reservation_id;
    rev.operation_ids = vec![r.operation_id];
    dev.publish(vault, &r, &rev.seal(key)).unwrap();
    s.reload().unwrap();
    let stale = wait_state(&dev, vault, &first.plan_id, "stale");
    assert!(
        stale
            .report
            .stale
            .as_deref()
            .unwrap_or("")
            .contains("referenced again"),
        "{stale:?}"
    );
    assert_eq!(stale.deleted, 0);
    assert_eq!(object_files(&w.target, vault).len(), 3);

    // A stale plan halts every other plan of the vault.
    let b = s.resolve("/b.bin").unwrap();
    s.commit(vec![Operation::new(OpKind::Purge, b)], &[])
        .unwrap();
    let second = submit(&dev, &s, &["local-1", "replica"]);
    std::thread::sleep(Duration::from_secs(5));
    let (pending, halted) = plan_state(&dev, vault, &second.plan_id);
    assert_eq!(pending.state, "pending");
    assert!(halted.unwrap_or_default().contains("halts all deletion"));
    assert_eq!(object_files(&w.target, vault).len(), 3);

    // Canceling the stale plan lets the next one run. It was signed after
    // the reference, against a catalog in which a1 stays purged, so it
    // removes a1 and b.bin on both targets; a2 survives.
    dev.cancel_plan(vault, &first.plan_id).unwrap();
    let done = wait_state(&dev, vault, &second.plan_id, "done");
    assert_eq!(done.deleted, 4, "{done:?}");
    assert_eq!(object_files(&w.target, vault).len(), 1);
    assert_eq!(object_files(&replica, vault).len(), 1);
}

#[test]
fn staging_of_a_canceled_upload_is_removed() {
    let Some(w) = World::configured("", LIMITS) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "kept.txt", b"committed data stays");
    let dev = device_store(&w, &s);
    let key = Identity::generate();
    let plain = sample(100_000, "staged");
    let bound = segment_object_bound(plain.len() as u64);
    let operation = Id::random();
    let session = dev.start_upload(vault, operation, &[bound]).unwrap();
    let sealed = drive_client::seal_segment(&key, &plain);
    let sid = Id::parse_hex(&session.session_id).unwrap();
    dev.put_segment(
        sid,
        0,
        Id::random(),
        sealed.reference.object_id,
        &sealed.object,
    )
    .unwrap();
    assert_eq!(object_files(&w.target, vault).len(), 2);
    dev.cancel_upload(sid, operation).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while object_files(&w.target, vault).len() != 1 {
        assert!(
            Instant::now() < deadline,
            "the staging object was not removed"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    let kept = object_files(&w.target, vault);
    assert!(!kept[0].ends_with(sealed.reference.object_id.hex()));
}

#[test]
fn a_plan_also_covers_a_target_that_was_added_after_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (early, late) = (tmp.path().join("replica"), tmp.path().join("late"));
    let Some(mut w) = World::configured(
        &replica_target(&early),
        "deletion_grace_seconds = 8\nabandoned_staging_seconds = 2\n",
    ) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "secret.bin", &sample(300_000, "purged"));
    add_file(&mut s, "keep.txt", b"kept");
    let dev = device_store(&w, &s);
    wait_replica(&dev, vault);
    let id = s.resolve("/secret.bin").unwrap();
    s.commit(vec![Operation::new(OpKind::Purge, id)], &[])
        .unwrap();
    let info = submit(&dev, &s, &["local-1", "replica"]);
    assert_eq!(info.report.delete.len(), 2);

    // During the grace a target joins, and another leaves for a while. The
    // new one gets a copy of the planned object before the plan runs.
    let with_early = fs::read_to_string(&w.service.config).unwrap();
    let without = with_early.replace(
        &replica_target(&early),
        &replica_target(&late).replace("\"replica\"", "\"late\""),
    );
    assert_ne!(with_early, without);
    fs::write(&w.service.config, without).unwrap();
    w.service.restart("");
    let done = wait_state(&dev, vault, &info.plan_id, "done");
    assert_eq!(done.deleted, 2, "{done:?}");
    assert_eq!(object_files(&w.target, vault).len(), 1);
    assert_eq!(object_files(&late, vault).len(), 1);

    // The target that was away still has the object. Its check deletes it
    // and keeps what is in use.
    assert_eq!(object_files(&early, vault).len(), 2);
    w.service.stop();
    fs::write(&w.service.config, with_early).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_drive-service"))
        .arg("--config")
        .arg(&w.service.config)
        .args(["check-target", "replica"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("0 lost, 1 purged"), "{said}");
    assert_eq!(
        object_files(&early, vault)
            .iter()
            .map(|p| p.file_name().unwrap().to_owned())
            .collect::<Vec<_>>(),
        object_files(&w.target, vault)
            .iter()
            .map(|p| p.file_name().unwrap().to_owned())
            .collect::<Vec<_>>()
    );
}
