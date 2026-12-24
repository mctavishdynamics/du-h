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
use serde_json::json;

const LIMITS: &str =
    "deletion_grace_seconds = 3\nabandoned_staging_seconds = 2\nstaging_cleanup_seconds = 1\n";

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
    until_ok(&format!("the plan is {want}"), || {
        let (info, _) = plan_state(dev, vault, plan);
        if info.state == want {
            Ok(info)
        } else {
            Err(format!("{info:?}"))
        }
    })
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
    until("the replica holds everything", || {
        let c = dev.coverage(vault).unwrap();
        let t = c.targets.iter().find(|t| t.target_id == "replica").unwrap();
        t.covered == c.head
    });
}

#[test]
fn deletion_plans_run_dry_then_wait_then_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let replica = tmp.path().join("replica");
    let Some(w) = World::configured(&replica_target(&replica), LIMITS) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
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
    until("the end of the grace", || clock() > info.execute_after);
    w.service.rounds("plans", 1);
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
        skip("DRIVE_TEST_DATABASE_URL is not set");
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
    until("the end of the grace", || clock() > second.execute_after);
    w.service.rounds("plans", 1);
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
        skip("DRIVE_TEST_DATABASE_URL is not set");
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
    until("the staging object is removed", || {
        object_files(&w.target, vault).len() == 1
    });
    let kept = object_files(&w.target, vault);
    assert!(!kept[0].ends_with(sealed.reference.object_id.hex()));
}

#[test]
fn a_plan_also_covers_a_target_that_was_added_after_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (early, late) = (tmp.path().join("replica"), tmp.path().join("late"));
    let Some(mut w) = World::configured(
        &replica_target(&early),
        "deletion_grace_seconds = 8\nabandoned_staging_seconds = 2\nstaging_cleanup_seconds = 1\n",
    ) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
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

/// The used bytes that the service answers, checked against the receipts.
fn used(w: &World, dev: &drive_remote::RemoteStore, vault: Id) -> wire::Usage {
    let read = || {
        let usage = dev.usage(vault).unwrap();
        let shown = dev.coverage(vault).unwrap().usage;
        let sum = "SELECT coalesce(sum(length), 0) FROM receipts WHERE deleted_at IS NULL";
        (
            usage,
            shown == Some(usage) && query(w, sum) == usage.used_bytes.to_string(),
        )
    };
    // A cleanup between the three answers makes them differ once.
    let (usage, same) = read();
    if same {
        return usage;
    }
    let (usage, same) = read();
    assert!(same, "{usage:?}");
    usage
}

fn refusal(s: &mut Session, bytes: usize) -> String {
    match s.stage_bytes(&sample(bytes, "too much"), 0, "more") {
        Ok(_) => panic!("the upload does not fit"),
        Err(e) => e.message,
    }
}

/// The quota counts each stored byte once, and a purge and a canceled
/// upload give their bytes back.
#[test]
fn the_quota_counts_what_is_stored() {
    let Some(w) = World::configured("", &format!("{LIMITS}quota_bytes = 1100000\n")) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "first.bin", &sample(450_000, "1"));
    let first = used(&w, &dev, vault);
    assert!((450_000..470_000).contains(&first.used_bytes), "{first:?}");
    assert_eq!((first.reserved_bytes, first.quota_bytes), (0, 1_100_000));
    add_file(&mut s, "second.bin", &sample(200_000, "2"));
    assert!(refusal(&mut s, 400_000).contains("quotaExceeded"));

    // An open upload holds its place, once.
    let bound = segment_object_bound(300_000);
    let operation = Id::random();
    let open = dev.start_upload(vault, operation, &[bound]).unwrap();
    assert_eq!(used(&w, &dev, vault).reserved_bytes, bound);
    let sealed = drive_client::seal_segment(&Identity::generate(), &sample(300_000, "3"));
    let sid = Id::parse_hex(&open.session_id).unwrap();
    dev.put_segment(
        sid,
        0,
        Id::random(),
        sealed.reference.object_id,
        &sealed.object,
    )
    .unwrap();
    let full = used(&w, &dev, vault);
    assert_eq!(full.reserved_bytes, 0);
    assert!(refusal(&mut s, 100_000).contains("quotaExceeded"));

    // The cleanup of the canceled upload makes room again.
    dev.cancel_upload(sid, operation).unwrap();
    until("the canceled upload counts no more", || {
        used(&w, &dev, vault).used_bytes != full.used_bytes
    });
    add_file(&mut s, "third.bin", &sample(300_000, "4"));

    // So does a purge, once its plan ran.
    assert!(refusal(&mut s, 300_000).contains("quotaExceeded"));
    purge_version(&mut s, "/first.bin", 0);
    let plan = submit(&dev, &s, &["local-1"]);
    let before = used(&w, &dev, vault).used_bytes;
    wait_state(&dev, vault, &plan.plan_id, "done");
    assert_eq!(before - used(&w, &dev, vault).used_bytes, first.used_bytes);
    add_file(&mut s, "fourth.bin", &sample(300_000, "5"));
}

/// A commit never names a file whose objects the cleanup took.
#[test]
fn a_commit_after_the_cleanup_of_its_upload_is_refused() {
    let Some(w) = World::configured("", LIMITS) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    let data = sample(100_000, "late");
    let staged = s.stage_bytes(&data, 0, "late.bin").unwrap();
    let (number, digest) = s.head();
    w.sql(
        "UPDATE upload_sessions SET state = 'expired', last_activity = now() - interval '31 days'",
    );
    until("the staged object goes", || {
        object_files(&w.target, vault).is_empty()
    });
    let mut op = Operation::new(OpKind::CreateFile, Id::random());
    op.parent_id = Some(s.state.root());
    op.name = Some(b"late.bin".to_vec());
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    let refused = dev
        .reserve(vault, number, digest, &[staged.version_id])
        .unwrap_err();
    assert!(refused.message.contains("missingReceipts"), "{refused:?}");
    // A client that names no version in its reservation is refused later.
    let refused = s.commit(vec![op], &[]).unwrap_err();
    assert!(refused.message.contains("missingReceipts"), "{refused:?}");
    assert_eq!(dev.head(vault).unwrap().visible.unwrap().number, number);
    s.reload().unwrap();
    add_file(&mut s, "late.bin", &data);
    assert_eq!(object_files(&w.target, vault).len(), 1);
}

/// Committed uploads are never looked at again, however many there are, and
/// an attempt that lost behind them still goes.
#[test]
fn the_cleanup_passes_committed_uploads_by() {
    let Some(w) = World::configured("", LIMITS) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "kept.txt", b"kept");
    let state = "SELECT string_agg(DISTINCT state, ',') FROM upload_sessions";
    assert_eq!(query(&w, state), "committed");
    let v = vault.hex();
    // 1500 committed uploads of long ago, and one after them whose first
    // attempt lost.
    w.sql(&format!(
        "WITH n AS (SELECT n, uuid_send(gen_random_uuid()) AS id FROM generate_series(1, 1501) n), \
         u AS (INSERT INTO upload_sessions (session_id, vault_id, operation_id, device_id, bounds, \
             target_id, state, last_activity) \
           SELECT id, '\\x{v}', id, id, '{{10}}', 'local-1', 'committed', \
             now() - interval '60 days' + n * interval '1 second' FROM n RETURNING 1), \
         a AS (INSERT INTO segment_attempts SELECT id, 0, id, id, 10, id, 'won' FROM n RETURNING 1) \
         INSERT INTO receipts (session_id, segment_index, attempt_id, object_id, length, digest, target_id) \
           SELECT id, 0, id, id, 10, id, 'local-1' FROM n"
    ));
    let lost = Id::random();
    w.sql(&format!(
        "INSERT INTO segment_attempts SELECT session_id, 0, '\\x{lost}', '\\x{lost}', 4, '\\x00', 'retired' \
         FROM upload_sessions ORDER BY last_activity DESC OFFSET 1 LIMIT 1"
    ));
    let folder = w.target.join(layout::OBJECTS_PREFIX).join(&v);
    fs::write(folder.join(lost.hex()), b"lost").unwrap();
    until("the lost attempt goes", || {
        !folder.join(lost.hex()).exists()
    });
    let ticks = || -> u64 {
        let stat = fs::read_to_string(format!("/proc/{}/stat", w.service.child.id())).unwrap();
        let f: Vec<&str> = stat.rsplit_once(") ").unwrap().1.split(' ').collect();
        f[11].parse::<u64>().unwrap() + f[12].parse::<u64>().unwrap()
    };
    let before = ticks();
    lasts(Duration::from_secs(5));
    w.service.rounds("staging", 2);
    let spent = ticks() - before;
    assert!(
        spent < 50,
        "{spent} hundredths of a second in some idle seconds"
    );
    assert_eq!(query(&w, "SELECT count(*) FROM staging_removed"), "1");
    assert_eq!(object_files(&w.target, vault).len(), 1);
}

/// The dry run of a large plan is quick, and tells what it does not know.
#[test]
fn a_dry_run_of_thousands_of_objects_is_quick() {
    let Some(w) = World::configured("", "deletion_grace_seconds = 3600\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (s, _kit, vault) = new_vault(&w);
    w.sql(&format!(
        "WITH s AS (INSERT INTO upload_sessions (session_id, vault_id, operation_id, device_id, \
             bounds, target_id, state) \
           VALUES ('\\x01', '\\x{vault}', '\\x01', '\\x01', '{{}}', 'local-1', 'committed')) \
         INSERT INTO receipts (session_id, segment_index, attempt_id, object_id, length, digest, target_id) \
           SELECT '\\x01', n, '\\x01', substr(sha256(int8send(n)), 1, 16), 7, sha256(int8send(n)), 'local-1' \
           FROM generate_series(1, 100000) n"
    ));
    w.sql("ANALYZE receipts");
    let digests = query(
        &w,
        "SELECT string_agg(encode(digest, 'hex'), ',') FROM receipts WHERE segment_index <= 10000",
    );
    let mut locators: Vec<Locator> = digests
        .split(',')
        .map(|d| Locator {
            target_id: "local-1".into(),
            key: layout::object_key(&vault, &Id::parse_hex(&d[..32]).unwrap()),
            length: 7,
            digest: drive_archive::Digest::parse_hex(d).unwrap(),
        })
        .collect();
    locators[0].length = 8;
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
    let dev = device_store(&w, &s);
    let start = Instant::now();
    let info = dev.submit_plan(vault, &bytes, &sig).unwrap();
    let took = start.elapsed();
    assert_eq!(
        (info.report.delete.len(), info.report.keep.len()),
        (9999, 1)
    );

    // Through another vault the plan cannot be found, and its identifier
    // cannot be used for another plan.
    let (theirs, _, other) = new_vault(&w);
    let through = device_store(&w, &theirs);
    let refused = through.cancel_plan(other, &info.plan_id).unwrap_err();
    assert!(refused.message.contains("nothing matches"), "{refused:?}");
    let mut second = plan;
    second.vault_id = other;
    second.signer_device = theirs.state.device();
    let (bytes, sig) = second.sign(&theirs.keys.device);
    let refused = through.submit_plan(other, &bytes, &sig).unwrap_err();
    assert!(refused.message.contains("operationConflict"), "{refused:?}");
    assert!(took < Duration::from_secs(2), "{took:?}");
}

/// A plan of many objects lets changes through between its batches, looks at
/// them, and never deletes what it does not own.
#[test]
fn a_long_plan_lets_changes_through() {
    let Some(mut w) = World::configured("", LIMITS) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    s.segment_bytes = 1000;
    s.window_bytes = 1000;
    add_file(&mut s, "long.bin", &sample(130_000, "long"));
    s.segment_bytes = 1 << 20;
    s.window_bytes = 1 << 16;
    w.service.restart("between-batches");
    let dev = device_store(&w, &s);
    let old = purge_version(&mut s, "/long.bin", 0);
    let plan = submit(&dev, &s, &["local-1"]);
    let all = object_files(&w.target, vault).len();
    assert!(all > 100, "{all} objects");
    until("the plan begins", || {
        object_files(&w.target, vault).len() != all
    });
    add_file(&mut s, "between.txt", b"between");
    // What the plan has marked cannot come back.
    let (n, head) = s.head();
    let refused = dev.reserve(vault, n, head, &[old.version_id]);
    assert!(refused.is_err(), "a deleted version was reserved");
    let (info, _) = plan_state(&dev, vault, &plan.plan_id);
    assert_eq!(info.state, "executing", "the change came through between");
    let done = wait_state(&dev, vault, &plan.plan_id, "done");
    assert_eq!(done.deleted as usize, all);
    assert_eq!(object_files(&w.target, vault).len(), 1);
}

/// With a rule of three, a file of five versions loses two in one signed
/// revision, once the owner confirmed it: also when the daemon is killed
/// while the service takes the revision. The daily run follows the rule from
/// then on, and both readers restore what is left.
#[test]
fn earlier_versions_go_by_the_rule_of_the_vault() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let envs = [("DRIVE_TEST_PERIODS", "100000,1")];
    let mut desk = Desk::with(&w, &envs);
    let put = |desk: &Desk, i: usize| {
        let f = desk.file("notes.txt", format!("text {i}").as_bytes());
        let (code, r) = desk
            .d
            .cli(&["upload", &f, "--on-collision", "version", "--wait"]);
        assert_eq!(code, 0, "{r}");
    };
    let kept = |desk: &Desk| -> Vec<usize> {
        let r = desk.ok(&["versions", "/notes.txt"]);
        let mut all = r["versions"].as_array().unwrap().clone();
        all.reverse();
        let left = all.iter().enumerate().filter(|(_, v)| v["purged"] == false);
        left.map(|(i, _)| i + 1).collect()
    };
    (1..=5).for_each(|i| put(&desk, i));
    // The default takes nothing, however often the cleanup runs.
    desk.d.rounds("cleanup", 2);
    assert_eq!(kept(&desk), [1, 2, 3, 4, 5]);

    // Without a person it only waits, and the daily cleanup says so.
    let set = desk.ok(&["version-limit", "last", "3"]);
    assert_eq!((&set["waits"], &set["versions"]), (&json!(true), &json!(2)));
    until("the cleanup says that a rule waits", || {
        desk.ok(&["gc", "list"])["automatic"]["limitWaits"] == true
    });
    assert_eq!(kept(&desk), [1, 2, 3, 4, 5]);

    slow_commits(&w);
    let head = || -> u64 {
        query(&w, "SELECT max(number) FROM revisions")
            .parse()
            .unwrap()
    };
    let before = head();
    let mut confirm = Command::new(&desk.d.bin)
        .args(["version-limit", "confirm", "--yes"])
        .env("DRIVE_HOME", &desk.d.home)
        .spawn()
        .unwrap();
    let sent = "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
                AND wait_event = 'PgSleep'";
    until("the revision is sent", || query(&w, sent) != "0");
    desk.d.child.kill().unwrap();
    desk.d.child.wait().unwrap();
    assert!(!confirm.wait().unwrap().success());
    w.sql("DROP TRIGGER slow ON revisions");
    let (bin, home) = (desk.d.bin.clone(), desk.d.home.clone());
    // What was replaced goes by itself after four seconds from now on.
    let envs = [("DRIVE_TEST_PERIODS", "4,1")];
    desk.d = DaemonProc::spawn_with(&bin, &home, "", &[], &envs);
    desk.unlock();
    until("the revision is there", || head() != before);
    assert_eq!(
        head(),
        before + 1,
        "the rule and the purge are one revision"
    );
    assert_eq!(kept(&desk), [3, 4, 5]);
    desk.ok(&["version-limit", "confirm", "--yes"]);
    assert_eq!(desk.ok(&["version-limit"])["waits"], false);

    // From now on the daily run follows it.
    put(&desk, 6);
    until("only the last three are left", || {
        // It does nothing while a plan waits for its grace.
        for p in desk.ok(&["gc", "list"])["plans"].as_array().unwrap() {
            if p["state"] == "pending" {
                desk.ok(&["gc", "cancel", p["planId"].as_str().unwrap()]);
            }
        }
        kept(&desk) == [4, 5, 6]
    });
    let kit = PathBuf::from(desk.at("kit"));
    for out in [Some(restore_all(&w, &kit)), restore_all_with_go(&w, &kit)] {
        let Some(out) = out else { continue };
        let mut texts: Vec<Vec<u8>> = restored(&out).into_values().collect();
        texts.sort();
        assert_eq!(texts, [b"text 4", b"text 5", b"text 6"]);
    }
}

/// A manifest that a later revision or a snapshot names, and whose objects
/// cannot be resolved, halts all deletion of the vault and says why.
#[test]
fn a_reference_that_cannot_be_resolved_halts_all_deletion() {
    let limits = "deletion_grace_seconds = 100000\nabandoned_staging_seconds = 1\nstaging_cleanup_seconds = 1\n";
    let Some(w) = World::configured("", limits) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "gone.bin", &sample(300_000, "gone"));
    add_file(&mut s, "kept.bin", &sample(200_000, "kept"));
    purge_version(&mut s, "/gone.bin", 0);
    // Signed before the revision that turns out to be unclear.
    let dead = drive_daemon::maintenance::unreferenced(&s);
    let (number, revision_digest) = s.head();
    let submit = |s: &Session| {
        let plan = DeletionPlan {
            vault_id: vault,
            plan_id: Id::random(),
            number,
            revision_digest,
            signer_device: s.state.device(),
            created_at: clock(),
            reason: "purged versions".into(),
            locators: dead
                .iter()
                .map(|(object, seg)| Locator {
                    target_id: "local-1".into(),
                    key: layout::object_key(&vault, object),
                    length: seg.ciphertext_length,
                    digest: seg.ciphertext_digest,
                })
                .collect(),
        };
        let (bytes, sig) = plan.sign(&s.keys.device);
        dev.submit_plan(vault, &bytes, &sig).unwrap()
    };
    add_file(&mut s, "later.bin", &sample(100_000, "later"));
    let digest_of = |s: &Session, path: &str| {
        let node = &s.catalog.nodes[&s.resolve(path).unwrap()];
        node.versions[0].manifest_digest.hex()
    };
    let (later, kept) = (digest_of(&s, "/later.bin"), digest_of(&s, "/kept.bin"));

    // With everything known, the plan is good.
    let good = submit(&s);
    assert_eq!(good.state, "pending", "{good:?}");
    assert_eq!(good.report.delete.len(), 1);
    dev.cancel_plan(vault, &good.plan_id).unwrap();

    // Each kind of damage halts the dry run, the list of plans says why, and
    // canceling the plan ends the halt.
    let halts = |s: &Session, why: &[&str]| {
        let info = submit(s);
        assert_eq!(info.state, "stale", "{info:?}");
        assert!(info.report.delete.is_empty(), "{info:?}");
        let halted = dev.plans(vault).unwrap().halted.expect("a halt");
        for part in why {
            let reason = info.report.stale.as_deref().unwrap();
            assert!(reason.contains(part), "{reason}");
            assert!(halted.contains(part), "{halted}");
        }
        dev.cancel_plan(vault, &info.plan_id).unwrap();
        assert!(dev.plans(vault).unwrap().halted.is_none());
    };
    let named = format!("revision {} references manifest", s.head().0);
    let forget = |digest: &str| {
        w.sql("DROP TABLE IF EXISTS lost");
        w.sql(&format!(
            "CREATE TABLE lost AS SELECT * FROM manifests WHERE digest = '\\x{digest}'"
        ));
        w.sql(&format!(
            "DELETE FROM manifests WHERE digest = '\\x{digest}'"
        ));
    };
    let remember = || w.sql("INSERT INTO manifests SELECT * FROM lost");

    // The database does not know the manifest of a later revision. The
    // cleanup of staging deletes nothing either: the upload of the manifest
    // looks like one that nobody finished.
    forget(&later);
    halts(&s, &[&named, "does not know"]);
    w.sql("UPDATE upload_sessions SET state = 'expired', last_activity = now() - interval '1 day'");
    w.service.rounds("staging", 2);
    assert_eq!(object_files(&w.target, vault).len(), 3);
    remember();

    // The manifest lists an object that no receipt records.
    w.sql(&format!(
        "CREATE TABLE lost_receipts AS SELECT * FROM receipts WHERE session_id = \
         (SELECT session_id FROM manifests WHERE digest = '\\x{later}')"
    ));
    w.sql("DELETE FROM receipts WHERE session_id IN (SELECT session_id FROM lost_receipts)");
    halts(&s, &[&named, "without a stored receipt"]);
    w.sql("INSERT INTO receipts SELECT * FROM lost_receipts");

    // A snapshot names what no later revision does.
    dev.put_record(vault, &s.snapshot().unwrap()).unwrap();
    forget(&kept);
    halts(&s, &["the snapshot of revision", "does not know"]);
    remember();

    // What breaks after a good dry run halts the execution.
    let info = submit(&s);
    assert_eq!(info.state, "pending", "{info:?}");
    forget(&later);
    w.sql("UPDATE deletion_plans SET execute_after = now() WHERE state = 'pending'");
    let ran = wait_state(&dev, vault, &info.plan_id, "stale");
    assert_eq!(ran.deleted, 0);
    assert!(dev.plans(vault).unwrap().halted.unwrap().contains(&named));
    assert_eq!(object_files(&w.target, vault).len(), 3);
}

/// A suspension never deletes: a plan whose time came waits for its end.
#[test]
fn no_plan_of_a_suspended_account_runs() {
    let Some(w) = World::configured("", LIMITS) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "a", &sample(50_000, "a"));
    purge_version(&mut s, "/a", 0);
    let target = dev.coverage(vault).unwrap().targets[0].target_id.clone();
    let before = object_files(&w.target, vault).len();
    let plan = submit(&dev, &s, &[&target]).plan_id;
    w.sql("UPDATE accounts SET suspended_at = now()");
    w.sql("UPDATE deletion_plans SET execute_after = now()");
    w.service.rounds("plans", 2);
    assert_eq!(plan_state(&dev, vault, &plan).0.state, "pending");
    assert_eq!(object_files(&w.target, vault).len(), before);
    w.sql("UPDATE accounts SET suspended_at = NULL");
    wait_state(&dev, vault, &plan, "done");
    assert!(object_files(&w.target, vault).len() < before);
}
