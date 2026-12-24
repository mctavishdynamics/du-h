//! Objects that are spread over several storages: each has its number of
//! copies, a full storage gives way to another, and no loss, stop or change
//! of the configuration costs a copy without a word. Needs
//! DRIVE_TEST_DATABASE_URL and, for buckets, DRIVE_TEST_S3FS; see `common`.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use drive_archive::kit::Kit;
use drive_archive::model::{OpKind, Operation};
use drive_archive::{layout, Digest, Id};
use drive_client::Session;
use drive_protocol as wire;
use drive_protocol::plan::{DeletionPlan, Locator};

fn local(id: &str, dir: &Path, more: &str) -> String {
    format!(
        "[[targets]]\nkind = \"server-local\"\nid = \"{id}\"\nroot = \"{}\"\nreplica = true\n{more}\n",
        dir.display()
    )
}

fn spread(copies: usize) -> String {
    format!("[placement]\nspread = true\ncopies = {copies}\n")
}

/// The names of the objects of the vault below a root.
fn objects(root: &Path, vault: Id) -> Vec<String> {
    let dir = root.join(layout::OBJECTS_PREFIX).join(vault.hex());
    let mut out: Vec<String> = fs::read_dir(dir)
        .map(|r| {
            r.flatten()
                .map(|e| e.file_name().into_string().unwrap())
                .filter(|n| !n.starts_with('.'))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// How many roots hold each object, by its bytes.
fn copies(roots: &[&Path], vault: Id) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for root in roots {
        for name in objects(root, vault) {
            *out.entry(name).or_default() += 1;
        }
    }
    out
}

fn coverage(w: &World, s: &Session) -> wire::Coverage {
    device_store(w, s).coverage(s.state.vault()).unwrap()
}

fn settled(w: &World, s: &Session) -> wire::Coverage {
    until_ok("every object has its copies", || {
        let c = coverage(w, s);
        let behind = c
            .targets
            .iter()
            .any(|t| !t.partial && t.lag > 0 || t.pending_objects > 0);
        if c.placement.unwrap().short_objects == 0 && !behind {
            Ok(c)
        } else {
            Err(format!("{c:?}"))
        }
    })
}

/// Restores with nothing but these roots.
fn restore(w: &World, kit: &Kit, roots: &[&Path]) -> (bool, PathBuf, String) {
    let kit_path = w.dir.path().join(format!("{}.kit", Id::random().hex()));
    fs::write(&kit_path, kit.render(None, None)).unwrap();
    let out = w.dir.path().join(format!("restore-{}", Id::random().hex()));
    let mut cmd = Command::new(reader());
    cmd.arg("restore").arg("--key-file").arg(&kit_path);
    for r in roots {
        cmd.arg("--source").arg(r);
    }
    let r = cmd.arg("--output").arg(&out).output().unwrap();
    let said = String::from_utf8_lossy(&[r.stdout, r.stderr].concat()).into_owned();
    (r.status.success(), out, said)
}

fn read(s: &Session, path: &str) -> Vec<u8> {
    let id = s.resolve(path).unwrap();
    let v = s.catalog.nodes[&id].versions.last().unwrap().clone();
    s.read_version(&v).unwrap()
}

fn landed(w: &World) -> String {
    query(
        w,
        "SELECT string_agg(DISTINCT target_id, ',' ORDER BY target_id) FROM receipts",
    )
}

#[test]
fn without_a_word_of_the_operator_every_storage_holds_everything() {
    let dir = tempfile::tempdir().unwrap();
    let second = dir.path().join("second");
    let Some(w) = World::with_targets(&local("second", &second, "")) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, kit, vault) = new_vault(&w);
    let data = sample(300_000, "whole");
    add_file(&mut s, "a.bin", &data);
    let c = settled(&w, &s);
    assert!(!c.placement.unwrap().spread);
    assert!(c.targets.iter().all(|t| !t.partial));
    assert_eq!(objects(&w.target, vault), objects(&second, vault));
    // The numbers of each storage are those of its files.
    for (t, root) in c.targets.iter().zip([&w.target, &second]) {
        let mut files = Vec::new();
        let mut dirs = vec![root.join("archive")];
        while let Some(d) = dirs.pop() {
            for f in fs::read_dir(d).unwrap().flatten() {
                match f.file_type().unwrap().is_dir() {
                    true => dirs.push(f.path()),
                    false => files.push((f.file_name(), f.metadata().unwrap().len())),
                }
            }
        }
        files.retain(|(name, _)| name != "target.json");
        let bootstrap = 1;
        let stored = t.stored.unwrap();
        let listed = stored.objects as usize;
        assert!(
            (files.len() - bootstrap..=files.len()).contains(&listed),
            "{listed} of {files:?}"
        );
        assert!(stored.bytes > 300_000);
    }
    for root in [&w.target, &second] {
        let (ok, out, said) = restore(&w, &kit, &[root]);
        assert!(ok, "{said}");
        assert_eq!(fs::read(out.join("a.bin")).unwrap(), data);
    }
}

#[test]
fn spread_objects_have_their_copies_and_a_lost_storage_costs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (second, third) = (dir.path().join("second"), dir.path().join("third"));
    let more = [local("second", &second, ""), local("third", &third, "")].concat();
    let Some(mut w) = World::with_targets(&(more + &spread(2))) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, kit, vault) = new_vault(&w);
    let data = sample(400_000, "spread");
    add_file(&mut s, "a.bin", &data);
    let c = settled(&w, &s);
    let first = w.target.clone();
    let roots = [first.as_path(), &second, &third];
    let found = copies(&roots, vault);
    assert!(!found.is_empty());
    assert!(found.values().all(|n| *n == 2), "{found:?}");
    // The third has only the records, and says so.
    assert!(c.targets[2].partial, "{c:?}");
    assert!(!c.targets[0].partial);
    // It covers no revision that needs an object, so no client counts it as
    // a copy of the file.
    let added = until_ok("the head", || device_store(&w, &s).head(vault)).visible;
    assert_eq!(c.targets[0].covered, added.unwrap().number);
    assert!(c.targets[2].covered < c.head, "{c:?}");
    let (ok, _, said) = restore(&w, &kit, &[&third]);
    assert!(!ok, "a part of the objects is no restore: {said}");

    // The first storage loses every object. The others give them, and a
    // check brings the copies back.
    w.service.stop();
    fs::remove_dir_all(first.join(layout::OBJECTS_PREFIX)).unwrap();
    w.service.restart("");
    s.reload().unwrap();
    assert_eq!(read(&s, "/a.bin"), data);
    w.service.stop();
    let (ok, said) = service_command(&w, &["check-target", "local-1"]);
    assert!(ok, "{said}");
    let found = copies(&roots, vault);
    assert!(found.values().all(|n| *n == 2), "{found:?}");

    // The operator takes the first storage's copy partner away for good: the
    // third gets the copies that are missing now.
    let text = fs::read_to_string(&w.service.config).unwrap();
    let cut = local("second", &second, "");
    fs::write(&w.service.config, text.replace(&cut, "")).unwrap();
    w.service.restart("");
    s.reload().unwrap();
    settled(&w, &s);
    let found = copies(&[&first, &third], vault);
    assert!(found.values().all(|n| *n == 2), "{found:?}");
    let (ok, out, said) = restore(&w, &kit, &[&third]);
    assert!(ok, "{said}");
    assert_eq!(fs::read(out.join("a.bin")).unwrap(), data);
}

#[test]
fn a_full_storage_gives_way_and_a_restore_takes_all_that_hold_a_part() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let bucket = |id: &str, more: &str| {
        let t = s3.target(id, id, "", id != "one");
        format!("{t}capacity_bytes = 1000000\n{more}\n")
    };
    let targets = [bucket("one", ""), bucket("two", ""), spread(1)].concat();
    let Some(mut w) = World::custom(&targets, s3.root.join("one")) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    w.service.stop();
    change_config(&w, "[limits]\n", "[limits]\ndisk_reserve_bytes = 1000\n");
    w.service.restart("");
    let (mut s, kit, vault) = new_vault(&w);
    let files: Vec<(String, Vec<u8>)> = (0..3)
        .map(|n| (format!("{n}.bin"), sample(350_000, &format!("file {n}"))))
        .collect();
    for (name, data) in &files[..2] {
        add_file(&mut s, name, data);
    }
    assert_eq!(landed(&w), "one", "below its warning the first takes all");
    add_file(&mut s, &files[2].0, &files[2].1);
    assert_eq!(landed(&w), "one,two", "at its warning it gives way");
    let c = settled(&w, &s);
    assert!(c.targets.iter().all(|t| t.partial), "{c:?}");
    for (name, data) in &files {
        assert_eq!(&read(&s, &format!("/{name}")), data);
    }
    // Each has the records of the head, or a restore from one alone would
    // rightly give the older vault that it knows.
    until("the records are at both", || {
        let known = "SELECT coalesce(min(covered), 0) = (SELECT max(number) FROM revisions \
                     WHERE state = 'visible') FROM replica_progress";
        query(&w, &format!("SELECT ({known})::text")) == "true"
    });
    // One of them is not the vault, both are.
    let (one, two) = (s3.root.join("one"), s3.root.join("two"));
    for root in [&one, &two] {
        assert!(!restore(&w, &kit, &[root]).0);
    }
    let (ok, out, said) = restore(&w, &kit, &[&one, &two]);
    assert!(ok, "{said}");
    for (name, data) in &files {
        assert_eq!(&fs::read(out.join(name)).unwrap(), data);
    }

    // Nothing is left for a large file, and that is said.
    let bounds = [600_000u64, 600_000];
    let dev = device_store(&w, &s);
    let refused = dev.start_upload(vault, Id::random(), &bounds).unwrap_err();
    assert!(
        refused.message.contains("nearly full"),
        "{}",
        refused.message
    );

    // Without the second bucket the service does not go on as if nothing
    // were missing.
    w.service.stop();
    let text = fs::read_to_string(&w.service.config).unwrap();
    let alone = text.replace(&bucket("two", ""), "").replace(&spread(1), "");
    fs::write(&w.service.config, alone).unwrap();
    let (ok, said) = service_command(&w, &["check-target", "one"]);
    assert!(!ok);
    assert!(said.contains("only it has"), "{said}");
    fs::write(&w.service.config, text).unwrap();
}

#[test]
fn a_version_that_fits_nowhere_whole_lands_in_parts() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let bucket = |id: &str| s3.target(id, id, "", id != "one") + "capacity_bytes = 30000000\n\n";
    let targets = [bucket("one"), bucket("two"), spread(1)].concat();
    let Some(mut w) = World::custom(&targets, s3.root.join("one")) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    w.service.stop();
    change_config(&w, "[limits]\n", "[limits]\ndisk_reserve_bytes = 1000\n");
    w.service.restart("");
    let (mut s, kit, vault) = new_vault(&w);
    let big = sample(40_000_000, "in parts");
    add_file(&mut s, "big.bin", &big);
    assert_eq!(landed(&w), "one,two");
    settled(&w, &s);
    let (one, two) = (s3.root.join("one"), s3.root.join("two"));
    assert!(copies(&[&one, &two], vault).values().all(|n| *n == 1));
    assert_eq!(read(&s, "/big.bin"), big);
    let (ok, out, said) = restore(&w, &kit, &[&one, &two]);
    assert!(ok, "{said}");
    assert_eq!(
        Digest::of(&fs::read(out.join("big.bin")).unwrap()),
        Digest::of(&big)
    );
}

#[test]
fn a_stop_while_copies_are_made_costs_none_and_a_purge_takes_all() {
    let dir = tempfile::tempdir().unwrap();
    let (second, third) = (dir.path().join("second"), dir.path().join("third"));
    let more = [local("second", &second, ""), local("third", &third, "")].concat();
    let Some(mut w) = World::configured(&(more + &spread(2)), "deletion_grace_seconds = 1\n")
    else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    w.service.stop();
    w.service.restart("after-placed-copy");
    s.reload().unwrap();
    add_file(&mut s, "a.bin", &sample(200_000, "stopped"));
    assert_ne!(w.service.expect_exit(), 0);
    w.service.restart("");
    settled(&w, &s);
    let first = w.target.clone();
    let roots = [first.as_path(), &second, &third];
    let found = copies(&roots, vault);
    assert!(found.values().all(|n| *n == 2), "{found:?}");

    let id = s.resolve("/a.bin").unwrap();
    let mut op = Operation::new(OpKind::Purge, id);
    op.version_id = Some(s.catalog.nodes[&id].versions[0].version_id);
    s.commit(vec![op], &[]).unwrap();
    let dead = drive_daemon::maintenance::unreferenced(&s);
    let (number, digest) = s.head();
    // The plan names one storage; it proves enough for every other.
    let locators = dead.iter().map(|(object, seg)| Locator {
        target_id: "local-1".into(),
        key: layout::object_key(&vault, object),
        length: seg.ciphertext_length,
        digest: seg.ciphertext_digest,
    });
    let plan = DeletionPlan {
        vault_id: vault,
        plan_id: Id::random(),
        number,
        revision_digest: digest,
        signer_device: s.state.device(),
        created_at: clock(),
        reason: "purged versions".into(),
        locators: locators.collect(),
    };
    let (bytes, sig) = plan.sign(&s.keys.device);
    let dev = device_store(&w, &s);
    dev.submit_plan(vault, &bytes, &sig).unwrap();
    until("the plan is done", || {
        dev.plans(vault).unwrap().plans[0].state == "done"
    });
    let left = copies(&roots, vault);
    for object in dead.keys() {
        assert!(!left.contains_key(&object.hex()));
    }
    w.service.rounds("replicate", 2);
    assert_eq!(copies(&roots, vault), left, "nothing comes back");
}

#[test]
fn spread_objects_come_together_again_and_a_restored_database_finds_them() {
    let dir = tempfile::tempdir().unwrap();
    let (second, third) = (dir.path().join("second"), dir.path().join("third"));
    let more = [local("second", &second, ""), local("third", &third, "")].concat();
    let Some(mut w) = World::with_targets(&(more + &spread(1))) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, kit, vault) = new_vault(&w);
    let old = sample(200_000, "before");
    add_file(&mut s, "old.bin", &old);
    settled(&w, &s);
    w.service.stop();
    w.back_up_database();
    // What came after the backup landed at the second storage.
    w.service.restart("");
    let new = sample(210_000, "after");
    s.reload().unwrap();
    add_file(&mut s, "new.bin", &new);
    settled(&w, &s);
    w.service.stop();
    let first = w.target.clone();
    let was = objects(&first, vault);
    let below = |root: &Path| root.join(layout::OBJECTS_PREFIX).join(vault.hex());
    fs::create_dir_all(below(&second)).unwrap();
    let later = query(
        &w,
        "SELECT string_agg(encode(object_id, 'hex'), ',') FROM receipts c JOIN upload_sessions s \
         USING (session_id) WHERE s.last_activity = (SELECT max(last_activity) FROM upload_sessions)",
    );
    for name in later.split(',') {
        assert!(was.contains(&name.to_string()));
        fs::rename(below(&first).join(name), below(&second).join(name)).unwrap();
    }
    w.restore_database();
    w.service.restart("");
    s.reload().unwrap();
    assert_eq!(read(&s, "/old.bin"), old);
    assert_eq!(read(&s, "/new.bin"), new);
    settled(&w, &s);
    let roots = [first.as_path(), &second, &third];
    let found = copies(&roots, vault);
    assert!(
        found.values().all(|n| *n == 1),
        "found, not copied: {found:?}"
    );
    // The next checks know where each belongs, and miss nothing.
    w.service.stop();
    for id in ["local-1", "second", "third"] {
        let (ok, said) = service_command(&w, &["check-target", id]);
        assert!(ok, "{said}");
        assert!(said.contains(" 0 copied, 0 repaired, 0 lost"), "{said}");
    }

    // Without `spread` every storage gets everything, the first one too.
    change_config(&w, &spread(1), "");
    w.service.restart("");
    s.reload().unwrap();
    until("nothing is partial", || {
        coverage(&w, &s)
            .targets
            .iter()
            .all(|t| !t.partial && t.pending_objects == 0)
    });
    for root in roots {
        assert_eq!(objects(root, vault).len(), found.len());
        let (ok, out, said) = restore(&w, &kit, &[root]);
        assert!(ok, "{said}");
        assert_eq!(fs::read(out.join("new.bin")).unwrap(), new);
    }
}

/// A folder names a storage, those in it inherit, and a storage without
/// room or without that name never stops an upload.
#[test]
fn new_files_go_to_the_storage_that_their_folder_names() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(tmp.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let bucket = |id: &str| s3.target(id, id, "", id != "one") + "capacity_bytes = 1000000\n\n";
    let targets = [bucket("one"), bucket("two"), spread(1)].concat();
    let Some(mut w) = World::custom(&targets, s3.root.join("one")) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    w.service.stop();
    change_config(&w, "[limits]\n", "[limits]\ndisk_reserve_bytes = 1000\n");
    w.service.restart("");
    let desk = Desk::new(&w);
    let session = desk.session(&w);
    let vault = session.state.vault();
    let (one, two) = (s3.root.join("one"), s3.root.join("two"));
    desk.ok(&["mkdir", "/Photos"]);
    desk.ok(&["mkdir", "/Photos/2024"]);
    let r = desk.ok(&["placement", "/Photos/2024"]);
    assert_eq!(
        (&r["targets"], &r["from"]),
        (&serde_json::json!([]), &serde_json::Value::Null)
    );
    let why = desk.refused(&["placement", "/Photos", "--storage", "three"]);
    assert!(why.contains("there are: one, two"), "{why}");
    assert!(desk
        .refused(&["placement", "/", "--storage", "two"])
        .contains("top folder"));
    desk.ok(&["placement", "/Photos", "--storage", "two"]);
    let r = desk.ok(&["placement", "/Photos/2024"]);
    assert_eq!(
        (&r["targets"], &r["from"], &r["spread"]),
        (&serde_json::json!(["two"]), &"/Photos".into(), &true.into()),
        "{r}"
    );
    let count = |root: &Path| objects(root, vault).len();
    let send = |name: &str, bytes: usize, to: &str| {
        let before = (count(&one), count(&two));
        desk.ok(&[
            "upload",
            &desk.file(name, &sample(bytes, name)),
            to,
            "--wait",
        ]);
        (count(&one) - before.0, count(&two) - before.1)
    };
    assert_eq!(send("a.jpg", 100_000, "/Photos/2024"), (0, 1));
    assert_eq!(send("b.txt", 1000, "/"), (1, 0));
    assert_eq!(send("large.jpg", 600_000, "/Photos"), (0, 1));
    // At its warning the storage of the folder gives way.
    assert_eq!(send("c.jpg", 100_000, "/Photos/2024"), (1, 0));
    desk.ok(&["placement", "/Photos", "--inherit"]);
    assert_eq!(send("d.jpg", 1000, "/Photos"), (1, 0));

    // The service got identifiers of storages and nothing of the folder.
    let wanted =
        "SELECT string_agg(DISTINCT array_to_string(wanted, ' '), '|') FROM upload_sessions \
         WHERE wanted <> '{}'";
    assert_eq!(query(&w, wanted), "two");
    let kit = desk.at("kit");
    for tool in [Some(reader()), go_reader(&w)].into_iter().flatten() {
        let out = w.dir.path().join(format!("restore-{}", Id::random().hex()));
        let r = Command::new(tool)
            .args(["restore", "--key-file", &kit, "--source"])
            .arg(&one)
            .arg("--source")
            .arg(&two)
            .arg("--output")
            .arg(&out)
            .output()
            .unwrap();
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let back = fs::read(out.join("Photos/2024/a.jpg")).unwrap();
        assert_eq!(back, sample(100_000, "a.jpg"));
    }
}
