//! A deletion plan never deletes when it is not certain what the vault
//! still needs (GarbageCollection.execution): a manifest that a later
//! revision or a snapshot names, and whose objects cannot be resolved,
//! halts all deletion of the vault and says why. Needs
//! DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::*;
use drive_archive::model::{OpKind, Operation};
use drive_archive::{layout, Id};
use drive_client::Session;
use drive_protocol as wire;
use drive_protocol::plan::{DeletionPlan, Locator};
use drive_remote::RemoteStore;

const LIMITS: &str = "deletion_grace_seconds = 100000\nabandoned_staging_seconds = 1\n";

/// A plan for what purges left behind, signed at the head of `s`.
fn plan(s: &Session) -> DeletionPlan {
    let vault = s.state.vault();
    let (number, revision_digest) = s.head();
    DeletionPlan {
        vault_id: vault,
        plan_id: Id::random(),
        number,
        revision_digest,
        signer_device: s.state.device(),
        created_at: clock(),
        reason: "purged versions".into(),
        locators: drive_daemon::maintenance::unreferenced(s)
            .iter()
            .map(|(object, seg)| Locator {
                target_id: "local-1".into(),
                key: layout::object_key(&vault, object),
                length: seg.ciphertext_length,
                digest: seg.ciphertext_digest,
            })
            .collect(),
    }
}

fn submit(dev: &RemoteStore, s: &Session, plan: &DeletionPlan) -> wire::PlanInfo {
    let again = DeletionPlan {
        plan_id: Id::random(),
        ..plan.clone()
    };
    let (bytes, sig) = again.sign(&s.keys.device);
    dev.submit_plan(plan.vault_id, &bytes, &sig).unwrap()
}

fn purge(s: &mut Session, path: &str) {
    let id = s.resolve(path).unwrap();
    s.commit(vec![Operation::new(OpKind::Purge, id)], &[])
        .unwrap();
}

#[test]
fn a_reference_that_cannot_be_resolved_halts_all_deletion() {
    let Some(w) = World::configured("", LIMITS) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &s);
    add_file(&mut s, "gone.bin", &sample(300_000, "gone"));
    add_file(&mut s, "kept.bin", &sample(200_000, "kept"));
    purge(&mut s, "/gone.bin");
    let plan = plan(&s);
    assert_eq!(plan.locators.len(), 1);
    add_file(&mut s, "later.bin", &sample(100_000, "later"));
    let digest_of = |s: &Session, path: &str| {
        s.catalog.nodes[&s.resolve(path).unwrap()].versions[0]
            .manifest_digest
            .hex()
    };
    let (later, kept) = (digest_of(&s, "/later.bin"), digest_of(&s, "/kept.bin"));
    let objects = || {
        let dir = w.target.join(layout::OBJECTS_PREFIX).join(vault.hex());
        fs::read_dir(dir).unwrap().count()
    };

    // With everything known, the plan is good.
    let good = submit(&dev, &s, &plan);
    assert_eq!(good.state, "pending", "{good:?}");
    assert_eq!(good.report.delete.len(), 1);
    dev.cancel_plan(vault, &good.plan_id).unwrap();

    // Each kind of damage halts the dry run, the list of plans says why, and
    // canceling the plan ends the halt.
    let halts = |s: &Session, why: &[&str]| {
        let info = submit(&dev, s, &plan);
        assert_eq!(info.state, "stale", "{info:?}");
        assert!(info.report.delete.is_empty(), "{info:?}");
        assert_eq!(info.report.keep.len(), 1, "{info:?}");
        let halted = dev.plans(vault).unwrap().halted.expect("a halt");
        for part in why {
            let reason = info.report.stale.as_deref().unwrap();
            assert!(reason.contains(part), "{reason}");
            assert!(halted.contains(part), "{halted}");
        }
        dev.cancel_plan(vault, &info.plan_id).unwrap();
        assert!(dev.plans(vault).unwrap().halted.is_none());
    };
    let number = s.head().0;

    // The database does not know the manifest of a later revision.
    w.sql(&format!(
        "CREATE TABLE lost AS SELECT * FROM manifests WHERE digest = '\\x{later}'"
    ));
    w.sql(&format!(
        "DELETE FROM manifests WHERE digest = '\\x{later}'"
    ));
    let named = format!("revision {number} references manifest");
    halts(&s, &[&named, "does not know"]);
    // The cleanup of staging deletes nothing either: the upload of the
    // manifest looks like one that nobody finished.
    w.sql("UPDATE upload_sessions SET state = 'expired', last_activity = now() - interval '1 day'");
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(objects(), 3);
    w.sql("INSERT INTO manifests SELECT * FROM lost");

    // The manifest lists an object that no receipt records.
    w.sql(&format!(
        "CREATE TABLE lost_receipts AS SELECT * FROM receipts WHERE session_id = \
         (SELECT session_id FROM manifests WHERE digest = '\\x{later}')"
    ));
    w.sql("DELETE FROM receipts WHERE session_id IN (SELECT session_id FROM lost_receipts)");
    halts(&s, &[&named, "without a stored receipt"]);

    // Without the record itself the counts of the index are compared.
    let key: String = w.ask(&format!(
        "SELECT record_key FROM manifests WHERE digest = '\\x{later}'"
    ));
    let record = w.target.join(&key);
    let bytes = fs::read(&record).unwrap();
    w.sql(&format!(
        "UPDATE manifests SET bytes = NULL WHERE digest = '\\x{later}'"
    ));
    fs::remove_file(&record).unwrap();
    halts(&s, &[&named, "receipts are not complete"]);
    w.sql("INSERT INTO receipts SELECT * FROM lost_receipts");
    let known = submit(&dev, &s, &plan);
    assert_eq!(known.state, "pending", "{known:?}");
    dev.cancel_plan(vault, &known.plan_id).unwrap();
    fs::write(&record, bytes).unwrap();

    // A snapshot names what no later revision does.
    dev.put_record(vault, &s.snapshot().unwrap()).unwrap();
    w.sql("TRUNCATE lost");
    w.sql(&format!(
        "INSERT INTO lost SELECT * FROM manifests WHERE digest = '\\x{kept}'"
    ));
    w.sql(&format!("DELETE FROM manifests WHERE digest = '\\x{kept}'"));
    halts(&s, &["the snapshot of revision", "does not know"]);
    w.sql("INSERT INTO manifests SELECT * FROM lost");

    // What breaks after a good dry run halts the execution.
    let info = submit(&dev, &s, &plan);
    assert_eq!(info.state, "pending", "{info:?}");
    w.sql(&format!(
        "DELETE FROM manifests WHERE digest = '\\x{later}'"
    ));
    w.sql("UPDATE deletion_plans SET execute_after = now() WHERE state = 'pending'");
    let end = Instant::now() + Duration::from_secs(30);
    let plans = loop {
        let p = dev.plans(vault).unwrap();
        if p.halted.is_some() {
            break p;
        }
        assert!(Instant::now() < end, "{p:?}");
        std::thread::sleep(Duration::from_millis(100));
    };
    let ran = plans.plans.iter().find(|p| p.plan_id == info.plan_id);
    assert_eq!(ran.unwrap().state, "stale");
    assert_eq!(ran.unwrap().deleted, 0);
    assert!(plans.halted.unwrap().contains(&named));
    assert_eq!(objects(), 3);
}
