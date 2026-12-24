//! The recovery drill that an owner starts (RecoveryDrill.ownerDrill): a
//! sample comes back with the kit alone, without the service, and is compared
//! with what the device verified; everything that would spoil a recovery
//! fails it with a reason. Needs DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::fs;
use std::path::Path;

use common::*;
use serde_json::{json, Value};

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let into = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &into);
        } else {
            fs::copy(e.path(), into).unwrap();
        }
    }
}

fn upload(d: &Desk, name: &str, data: &[u8]) {
    let file = d.file(name, data);
    let job = d.ok(&["upload", &file, "/"])["job"].as_i64().unwrap();
    d.wait(job, "complete");
}

/// Every object of the storage at `root`.
fn objects(root: &Path) -> Vec<std::path::PathBuf> {
    let vault = fs::read_dir(root.join("archive/objects")).unwrap().next();
    let vault = vault.unwrap().unwrap().path();
    fs::read_dir(vault)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect()
}

fn failed(d: &Desk, args: &[&str]) -> String {
    let (code, r) = d.d.cli(args);
    assert_eq!((code, &r["last"]["passed"]), (3, &json!(false)), "{r}");
    assert_eq!(r["last"]["at"].as_u64().map(|at| at > 0), Some(true));
    assert!(!d.d.home.join("state/drill").exists());
    r["last"]["problems"].to_string()
}

#[test]
fn a_drill_restores_a_sample_without_the_service_and_names_every_failure() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let hold = w.dir.path().join("hold");
    let hold_text = hold.display().to_string();
    let d = Desk::with(&w, &[("DRIVE_TEST_DRILL_HOLD", &hold_text)]);
    let kit = d.at("kit");
    // Without a read path of its own there is no drill, and nothing is kept.
    let why = d.refused(&["drill", &kit]);
    assert!(why.contains("read path"), "{why}");
    assert_eq!(d.ok(&["drill"])["last"], Value::Null);
    let good = w.dir.path().join("good");
    for i in 0..9 {
        let data = sample(40_000 + i, &format!("MARKER-drill-{i}"));
        upload(&d, &format!("file-{i}.bin"), &data);
    }
    copy(&w.target, &good);
    d.ok(&["access", "add", "good", "--source", &d.at("good")]);

    // The service is gone, and the sample still comes back and compares.
    w.service.stop();
    let r = d.ok(&["drill", &kit]);
    let last = &r["last"];
    assert_eq!(last["passed"], true, "{r}");
    assert_eq!(
        (&last["files"], &last["vaultFiles"]),
        (&json!(6), &json!(9))
    );
    assert_eq!(last["problems"], json!([]));
    assert_eq!(last["rootHead"], last["head"]);
    let drill = d.d.home.join("state/drill");
    assert!(!drill.exists());
    assert_eq!(d.ok(&["status"])["drill"]["last"], *last);

    // A lock in the middle takes the restored files away and proves nothing.
    fs::write(&hold, "").unwrap();
    d.call(json!({"op": "drill", "kit": kit})).unwrap();
    let restored = || every_stored_byte(&d.d.home.join("state"));
    until("the restored files", || {
        drill.exists() && contains(&restored(), b"MARKER-drill-8")
    });
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(&drill).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    let twice = d.call(json!({"op": "drill", "kit": kit})).unwrap_err();
    assert!(twice.contains("already"), "{twice}");
    d.ok(&["lock"]);
    assert!(!drill.exists(), "the lock left decrypted files");
    fs::remove_file(&hold).unwrap();
    d.unlock();
    until("its end", || d.ok(&["drill"])["running"] == false);
    assert_eq!(d.ok(&["drill"])["last"], *last);

    // Nothing of the kit is on the disk of the device.
    let text = fs::read_to_string(&kit).unwrap();
    let Ok(drive_archive::kit::KitFile::Open(open)) = drive_archive::kit::Kit::parse(&text) else {
        panic!("the kit does not open");
    };
    let line = text.lines().skip_while(|l| !l.starts_with("-----BEGIN"));
    let line = line.skip(1).max_by_key(|l| l.len()).unwrap();
    for part in [line.as_bytes(), &open.recovery_identity.secret_bytes()] {
        assert!(!contains(&restored(), part));
    }

    // Damage in the storage.
    let bad = w.dir.path().join("bad");
    copy(&good, &bad);
    for o in objects(&bad) {
        let mut b = fs::read(&o).unwrap();
        let at = b.len() / 2;
        b[at] ^= 1;
        fs::write(&o, b).unwrap();
    }
    d.ok(&["access", "add", "bad", "--source", &d.at("bad")]);
    let why = d.refused(&["drill", &kit]);
    assert!(why.contains("bad, good"), "{why}");
    let why = failed(&d, &["drill", &kit, "--read-path", "bad"]);
    assert!(
        why.contains("damaged") && why.contains("file-8.bin"),
        "{why}"
    );
    // Loss.
    for o in objects(&bad) {
        fs::remove_file(o).unwrap();
    }
    let why = failed(&d, &["drill", &kit, "--read-path", "bad"]);
    assert!(why.contains("missing"), "{why}");
    // The disk is not there at all.
    fs::rename(&bad, w.dir.path().join("away")).unwrap();
    failed(&d, &["drill", &kit, "--read-path", "bad"]);
    // Shown until the next one passes.
    assert_eq!(d.ok(&["status"])["drill"]["last"]["passed"], false);
    d.ok(&["drill", &kit, "--read-path", "good"]);
    assert_eq!(d.ok(&["status"])["drill"]["last"]["passed"], true);
}

#[test]
fn a_drill_fails_with_the_kit_of_another_vault_and_with_an_outdated_one() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let d = Desk::new(&w);
    let kit = d.at("kit");
    upload(&d, "one.txt", b"one");
    // A copy from before the next file is behind, and says so.
    copy(&w.target, &w.dir.path().join("early"));
    upload(&d, "two.txt", b"two");
    d.ok(&["access", "add", "early", "--source", &d.at("early")]);
    let r = d.ok(&["drill", &kit]);
    let n = |k: &str| r["last"][k].as_u64().unwrap();
    assert!(n("rootHead") < n("head") && n("vaultFiles") == 1, "{r}");
    d.ok(&["access", "remove", "early"]);

    let root = d.at("root");
    std::os::unix::fs::symlink(&w.target, &root).unwrap();
    d.ok(&["access", "add", "root", "--source", &root]);
    // Another vault: its kit with this storage, and its kit with its storage.
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/archives");
    let foreign = |name: &str| fixtures.join(name).display().to_string();
    failed(&d, &["drill", &foreign("names/vault.kit")]);
    let store = foreign("names/store");
    d.ok(&["access", "add", "foreign", "--source", &store]);
    let args = [
        "drill",
        &foreign("names/vault.kit"),
        "--read-path",
        "foreign",
    ];
    let why = failed(&d, &args);
    assert!(why.contains("another vault"), "{why}");
    d.ok(&["access", "remove", "foreign"]);

    // A kit whose key was replaced does not open what came after.
    d.ok(&["drill", &kit]);
    let new = d.at("new-kit");
    d.ok(&["recovery-key", "begin", "--out", &new]);
    d.ok(&["recovery-key", "finish", &new]);
    upload(&d, "three.txt", b"three");
    let why = failed(&d, &["drill", &kit]);
    assert!(why.contains("three.txt") || why.contains("key"), "{why}");
    d.ok(&["drill", &new]);
}
