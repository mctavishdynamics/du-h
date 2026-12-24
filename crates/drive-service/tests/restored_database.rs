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
use drive_archive::layout;
use drive_archive::model::{OpKind, Operation, Revision};
use drive_client::resolve::{confirmation, overview, resolve_history, Head};
use drive_client::{Session, Store};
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

/// Copies every file of `from` that `to` does not have.
fn add_files(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let there = to.join(e.file_name());
        if e.path().is_dir() {
            add_files(&e.path(), &there);
        } else if !there.exists() {
            fs::copy(e.path(), there).unwrap();
        }
    }
}

fn names(s: &Session) -> Vec<String> {
    let root = s.state.root();
    let mut out: Vec<String> = ["base.txt", "a.txt", "b1.txt", "b2.txt", "c.txt"]
        .into_iter()
        .filter(|n| s.resolve(&format!("/{n}")).is_ok_and(|id| id != root))
        .map(String::from)
        .collect();
    out.sort();
    out
}

#[test]
fn a_fork_in_storage_stops_only_its_vault_until_the_owner_chose() {
    let Some(mut w) = World::configured("", "reservation_seconds = 2\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    let (mut other, _kit, _) = new_vault(&w);
    add_file(&mut s, "base.txt", b"base");
    let start = s.state.clone();
    w.service.stop();
    w.back_up_database();
    let base = w.dir.path().join("base-files");
    add_files(&w.target, &base);
    let backup = |w: &World| {
        w.restore_database();
        w.back_up_database();
    };

    // Two services went on from the same backup, each with its own storage.
    w.service.restart("");
    add_file(&mut s, "a.txt", b"a");
    w.service.stop();
    backup(&w);
    let first = w.dir.path().join("first-files");
    fs::rename(&w.target, &first).unwrap();
    add_files(&base, &w.target);
    w.service.restart("");
    let mut branch = reopen(&w, &start, "owner").unwrap();
    add_file(&mut branch, "b1.txt", b"b1");
    add_file(&mut branch, "b2.txt", b"b2");
    w.service.stop();
    backup(&w);
    add_files(&first, &w.target);

    // The service starts, serves the other vault and shows both branches.
    w.service.restart("");
    add_file(&mut other, "fine.txt", b"fine");
    let store = std::sync::Arc::new(vault_store(&w, &start, "owner"));
    let seen = overview(store.as_ref(), &start, clock).unwrap();
    assert_eq!(seen["kind"], "fork", "{seen}");
    let refused = reopen(&w, &start, "owner")
        .err()
        .expect("a forked vault opened");
    assert!(refused.message.contains("fork"), "{refused}");
    let dev = vault_store(&w, &start, "owner").remote;
    // A device that still has its branch open cannot go on with it.
    let (n, end) = s.head();
    let r = dev.reserve(vault, n, end, &[]).unwrap();
    let mut op = Operation::new(OpKind::CreateFolder, drive_archive::Id::random());
    op.parent_id = Some(s.state.root());
    op.name = Some(b"new".to_vec());
    let key = &s.keys.device;
    let bytes = s.sign_revision(n, end, vec![op], &[], None, key, s.state.device());
    let mut rev = Revision::open(&bytes).unwrap().revision;
    rev.reservation_id = r.reservation_id;
    rev.operation_ids = vec![r.operation_id];
    let taken = dev.publish(vault, &r, &rev.seal(key)).unwrap_err();
    assert!(taken.message.contains("historyForked"), "{taken}");
    assert_eq!(
        query(&w, "SELECT string_agg(kind, ',') FROM vault_holds"),
        "fork"
    );
    std::thread::sleep(Duration::from_millis(2500));

    let (a, b) = (s.head(), branch.head());
    let lost = Head {
        number: a.0,
        digest: a.1,
    };
    let kept = resolve_history(
        store,
        branch.state.clone(),
        clock,
        b.1,
        None,
        &confirmation(&[lost]),
        None,
    )
    .unwrap();
    assert_eq!(names(&kept), ["b1.txt", "b2.txt", "base.txt"]);
    assert_eq!(query(&w, "SELECT count(*) FROM vault_holds"), "0");
    assert_eq!(query(&w, "SELECT count(*) FROM fork_revisions"), "0");
    let given_up = "SELECT count(*) FROM abandoned_revisions";
    assert_eq!(query(&w, given_up), "1", "devices can still see it");
    let mut kept = reopen(&w, &kept.state, "owner").unwrap();
    add_file(&mut kept, "c.txt", b"c");

    // A backup from before the fork continues behind the choice.
    w.service.stop();
    w.restore_database();
    w.service.restart("");
    let mut after = reopen(&w, &kept.state, "owner").unwrap();
    assert_eq!(after.head(), kept.head());
    assert_eq!(names(&after), ["b1.txt", "b2.txt", "base.txt", "c.txt"]);
    assert_eq!(query(&w, "SELECT count(*) FROM vault_holds"), "0");
    assert_eq!(query(&w, given_up), "1");
    add_file(&mut after, "a.txt", b"a again");
}

#[test]
fn a_vault_without_a_database_is_adopted_for_its_owner() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    w.service.stop();
    w.back_up_database();
    w.service.restart("");
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "base.txt", b"base");
    add_file(&mut s, "a.txt", b"a");
    let id = vault.to_string();
    let adopt = ["adopt-vault", &id, "--account", "owner"];
    w.service.stop();
    let (done, said) = service_command(&w, &adopt);
    assert!(!done && said.contains("already"), "{said}");

    // The database and every backup with something in it are gone.
    w.restore_database();
    w.service.restart("");
    assert!(reopen(&w, &s.state, "owner").is_err());
    w.service.stop();
    let (done, said) =
        service_command(&w, &["adopt-vault", &"ab".repeat(16), "--account", "owner"]);
    assert!(!done && said.contains("no recovery root"), "{said}");
    let (done, said) = service_command(&w, &adopt);
    assert!(done, "{said}");
    w.service.restart("");
    assert!(reopen(&w, &s.state, "stranger").is_err());
    let mut again = reopen(&w, &s.state, "owner").unwrap();
    assert_eq!(again.head(), s.head());
    add_file(&mut again, "c.txt", b"c");
    assert_eq!(names(&again), ["a.txt", "base.txt", "c.txt"]);
    let v = again.catalog.nodes[&again.resolve("/a.txt").unwrap()].versions[0].clone();
    assert_eq!(again.read_version(&v).unwrap(), b"a");
    let stored = device_store(&w, &again).usage(vault).unwrap().used_bytes;
    assert!(stored > 0, "the adopted objects count in the quota");
}

/// Purged and deleted after the backup: the restored database does not know
/// why the objects are gone. A new plan of the owner says so.
#[test]
fn what_was_purged_after_the_backup_is_not_called_lost() {
    use drive_protocol::plan::{DeletionPlan, Locator};
    let limits = "deletion_grace_seconds = 1\n";
    let Some(mut w) = World::configured("", limits) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "a.txt", b"a");
    add_file(&mut s, "base.txt", b"base");
    w.service.stop();
    w.back_up_database();
    w.service.restart("");
    let node = s.resolve("/a.txt").unwrap();
    let version = s.catalog.nodes[&node].versions[0].version_id;
    let mut op = Operation::new(OpKind::Purge, node);
    op.version_id = Some(version);
    s.commit(vec![op], &[]).unwrap();
    let submit = |w: &World| {
        let (number, digest) = s.head();
        let locators = drive_daemon::maintenance::unreferenced(&s)
            .iter()
            .map(|(object, seg)| Locator {
                target_id: "local-1".into(),
                key: layout::object_key(&vault, object),
                length: seg.ciphertext_length,
                digest: seg.ciphertext_digest,
            })
            .collect();
        let plan = DeletionPlan {
            vault_id: vault,
            plan_id: drive_archive::Id::random(),
            number,
            revision_digest: digest,
            signer_device: s.state.device(),
            created_at: clock(),
            reason: "purged".into(),
            locators,
        };
        let (bytes, sig) = plan.sign(&s.keys.device);
        let dev = device_store(w, &s);
        dev.submit_plan(vault, &bytes, &sig).unwrap();
        let end = Instant::now() + Duration::from_secs(30);
        while dev
            .plans(vault)
            .unwrap()
            .plans
            .iter()
            .any(|p| p.state != "done")
        {
            assert!(Instant::now() < end, "the plan never ran");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    submit(&w);
    w.service.stop();
    w.restore_database();
    w.service.restart("");
    w.service.stop();
    let (done, said) = service_command(&w, &["check-target", "local-1"]);
    assert!(done, "{said}");
    assert!(said.contains(" 0 lost"), "{said}");
    assert!(said.contains(", 1 unexplained"), "{said}");
    w.service.restart("");
    submit(&w);
    w.service.stop();
    let (done, said) = service_command(&w, &["check-target", "local-1"]);
    assert!(done, "{said}");
    assert!(
        said.contains(" 0 lost") && said.contains(", 0 unexplained"),
        "{said}"
    );
    // An object that is gone later is a loss as ever.
    let objects = w.target.join("archive/objects").join(vault.hex());
    let last = fs::read_dir(&objects).unwrap().next().unwrap().unwrap();
    fs::remove_file(last.path()).unwrap();
    let (done, said) = service_command(&w, &["check-target", "local-1"]);
    assert!(!done && said.contains("1 lost"), "{said}");
}
