//! The restore of a vault from its kit into a folder by the daemon of a
//! computer without a vault (RecoveredRestore), against the same restore by
//! the recovery reader. It needs no database.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::*;
use serde_json::{json, Value};

fn archives() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/archives")
}

/// A daemon on a computer without a vault.
fn empty_desk(dir: &Path, faults: &str) -> Desk {
    let bin = workspace_bin("drive-daemon", "drive");
    Desk {
        d: DaemonProc::spawn(&bin, &dir.join("device"), faults),
        pass: dir.join("pass"),
        dir: dir.to_path_buf(),
    }
}

/// The arguments that both programs take.
fn vault(kit: &str, store: &str, more: &[&str]) -> Vec<String> {
    let at = |p: &str| archives().join(p).display().to_string();
    let mut all = vec!["--source".into(), at(store)];
    all.extend(more.iter().map(|m| match m.starts_with("@") {
        true => at(&m[1..]),
        false => m.to_string(),
    }));
    all.extend(["--output".into(), "OUT".into(), "KIT".into(), at(kit)]);
    all
}

fn args(all: &[String], out: &Path, kit: &str) -> Vec<String> {
    let one = |a: &String| match &a[..] {
        "OUT" => out.display().to_string(),
        "KIT" => kit.to_string(),
        _ => a.clone(),
    };
    all.iter().map(one).collect()
}

fn drive(desk: &Desk, command: &str, more: &[String]) -> (i32, Value) {
    let mut all = vec!["restore-recovered", command];
    all.extend(more.iter().map(|a| &a[..]));
    desk.d.cli(&all)
}

/// Every reason of the reader, as its summary has them.
fn said(text: &str) -> Vec<String> {
    let lines = text.lines().filter_map(|l| l.strip_prefix("  - "));
    lines.map(str::to_string).collect()
}

fn problems(r: &Value) -> Vec<String> {
    let text = |v: &Value| v.as_str().unwrap().to_string();
    let list = r["problems"].as_array().unwrap().iter();
    list.map(|p| format!("{}: {}", text(&p["outcome"]), text(&p["reason"])))
        .collect()
}

fn folders(out: &Path) -> Vec<PathBuf> {
    let mut all = vec![out.to_path_buf()];
    let mut i = 0;
    while i < all.len() {
        let below = fs::read_dir(&all[i]).unwrap().flatten();
        all.extend(
            below
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect::<Vec<_>>(),
        );
        i += 1;
    }
    all
}

/// The daemon and the program give the same bytes, codes and words.
#[test]
fn a_restore_of_the_daemon_is_that_of_the_reader() {
    let fork = |r: &Value| r["branches"][0]["branch"].as_str().unwrap()[..12].to_string();
    let dir = tempfile::tempdir().unwrap();
    let desk = empty_desk(dir.path(), "");
    let cases: &[(&str, i32, Vec<String>)] = &[
        (
            "good",
            0,
            vault("history/vault.kit", "history/store", &["--include-trash"]),
        ),
        (
            "missing object",
            20,
            vault(
                "damage-missing-object/vault.kit",
                "damage-missing-object/store",
                &[],
            ),
        ),
        (
            "changed byte",
            22,
            vault(
                "damage-changed-byte/vault.kit",
                "damage-changed-byte/store",
                &[],
            ),
        ),
        (
            "fork",
            23,
            vault("history-fork/vault.kit", "history-fork/store", &[]),
        ),
        (
            "rollback",
            21,
            vault(
                "history-replayed-old-head/vault.kit",
                "history-replayed-old-head/store",
                &["--checkpoint", "@history-replayed-old-head/head.checkpoint"],
            ),
        ),
        (
            "names",
            0,
            vault("names/vault.kit", "names/store", &["--current-only"]),
        ),
    ];
    for (n, (what, code, case)) in cases.iter().enumerate() {
        let by_reader = dir.path().join(format!("reader-{n}"));
        let program = |case: &[String], out: &Path| {
            let r = Command::new(reader())
                .arg("restore")
                .args(args(case, out, "--key-file"))
                .output()
                .unwrap();
            let text = String::from_utf8(r.stdout).unwrap();
            (r.status.code().unwrap(), said(&text), text)
        };
        let (want, reasons, text) = program(case, &by_reader);
        let by_daemon = dir.path().join(format!("daemon-{n}"));
        let mut mine = args(case, &by_daemon, "--kit");
        // The look writes nothing.
        let mut check = mine.clone();
        check.push("--check".into());
        let (_, r) = drive(&desk, "start", &check);
        assert!(!by_daemon.exists(), "{what}: {r}");
        if *what == "missing object" {
            assert!(problems(&r)[0].contains("large.bin"), "{r}");
        }
        assert_eq!(want, *code, "{what}: {text}");
        if *what == "fork" {
            assert_eq!(r["state"], "needsBranch", "{r}");
            assert!(!by_reader.exists());
            assert_eq!(problems(&r), reasons);
            assert_eq!(r["branches"].as_array().unwrap().len(), 2, "{r}");
            // With a branch both restore the same. A look at it comes first.
            let branch = fork(&r);
            let look = |more: Value| {
                let mut req = json!({"op": "restore-resume", "check": true});
                for (k, v) in more.as_object().unwrap() {
                    req[k] = v.clone();
                }
                desk.call(req).unwrap();
                until(&desk, "checked")
            };
            let all = look(json!({"branch": branch}));
            assert!(all["files"].as_u64().unwrap() > 0, "{all}");
            assert_eq!(all["currentOnly"], false);
            let source = all["sources"][0]["source"].as_str().unwrap();
            assert!(source.ends_with("history-fork/store"), "{all}");
            let now = look(json!({"currentOnly": true}));
            assert!(now["files"].as_u64() <= all["files"].as_u64(), "{now}");
            assert_eq!(now["currentOnly"], true);
            let again = look(json!({"currentOnly": false}));
            assert_eq!(again["files"], all["files"], "{again}");
            assert!(!by_daemon.exists());
            let more = ["--branch".to_string(), branch];
            let (want, reasons, _) = program(&[case.clone(), more.to_vec()].concat(), &by_reader);
            let (code, r) = drive(&desk, "resume", &[&more[..], &["--wait".into()]].concat());
            assert_eq!((code, problems(&r)), (want, reasons), "{r}");
        } else {
            assert_eq!(r["state"], "checked", "{what}: {r}");
            desk.ok(&["restore-recovered", "cancel"]);
            mine.push("--wait".into());
            let (got, r) = drive(&desk, "start", &mine);
            assert_eq!((got, problems(&r)), (want, reasons), "{what}: {r}");
            assert_eq!(
                r["state"],
                if want == 0 { "complete" } else { "incomplete" }
            );
            if want == 0 {
                assert_eq!(r["filesDone"], r["files"], "{r}");
                assert_eq!(r["bytesDone"], r["bytes"], "{r}");
            }
        }
        assert_eq!(restored(&by_daemon), restored(&by_reader), "{what}");
        for f in folders(&by_daemon) {
            let mode = |p: &Path| fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&f), 0o700, "{}", f.display());
            for e in fs::read_dir(&f)
                .unwrap()
                .flatten()
                .filter(|e| e.path().is_file())
            {
                assert_eq!(mode(&e.path()), 0o600, "{}", e.path().display());
            }
        }
    }
}

fn until(desk: &Desk, state: &str) -> Value {
    until_ok(state, || {
        let r = desk.call(json!({"op": "restore-status"})).unwrap();
        if r["state"] == state {
            Ok(r)
        } else {
            Err(r)
        }
    })
}

/// Who goes on at the very moment in which the look ends is heard: the
/// thread that looked is held back here after it said that it is done.
#[test]
fn what_follows_a_look_at_once_is_not_lost() {
    let dir = tempfile::tempdir().unwrap();
    let bin = workspace_bin("drive-daemon", "drive");
    let slow = [("DRIVE_TEST_LINGER_MS", "1500")];
    let desk = Desk {
        d: DaemonProc::spawn_with(&bin, &dir.path().join("device"), "", &[], &slow),
        pass: dir.path().join("pass"),
        dir: dir.path().to_path_buf(),
    };
    let from = |p: &str| archives().join(p).display().to_string();
    let (kit, store) = (from("history/vault.kit"), from("history/store"));
    let out = dir.path().join("restored").display().to_string();
    let old = ["--kit", &kit, "--source", &store];
    for kind in ["restore-recovered", "import-recovered"] {
        let (_, r) = desk
            .d
            .cli(&[&[kind, "start", "--check"], &old[..]].concat());
        assert_eq!(r["state"], "checked", "{r}");
        if kind == "restore-recovered" {
            let files = r["files"].as_u64().unwrap();
            assert!(files > 0, "{r}");
            let (code, r) = desk.d.cli(&[kind, "resume", "--output", &out, "--wait"]);
            assert_eq!((code, &r["state"]), (0, &json!("complete")), "{r}");
        } else {
            desk.d.cli(&[kind, "resume"]);
            until_ok("the vault that it waits for", || {
                let r = desk.call(json!({"op": "import-status"})).unwrap();
                match r["state"] == "waitingForVault" {
                    true => Ok(()),
                    false => Err(r),
                }
            });
        }
    }
}

/// The daemon ends in the middle of a file and between two files; a lock,
/// another passphrase, a folder that is gone, and what it refuses.
#[test]
fn a_restore_that_was_cut_leaves_no_half_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = empty_desk(dir.path(), "restore-in-a-file");
    let out = dir.path().join("restored");
    let case = vault("kit-passphrase/vault.kit", "history/store", &[]);
    let pass = archives()
        .join("kit-passphrase/passphrase.txt")
        .display()
        .to_string();
    let mut start = args(&case, &out, "--kit");
    let (code, r) = drive(&desk, "start", &start);
    assert!(
        code != 0 && r["error"].as_str().unwrap().contains("passphrase"),
        "{r}"
    );
    start.extend(["--kit-passphrase-file".into(), pass.clone()]);

    // Never into a folder with something in it, nor into the storage.
    fs::create_dir(&out).unwrap();
    fs::write(out.join("mine"), "mine").unwrap();
    let (_, r) = drive(&desk, "start", &start);
    assert!(r["error"].as_str().unwrap().contains("not empty"), "{r}");
    fs::remove_file(out.join("mine")).unwrap();
    let inside = args(&case, &archives().join("history/store/new"), "--kit");
    let (_, r) = drive(
        &desk,
        "start",
        &[&inside[..], &start[start.len() - 2..]].concat(),
    );
    assert!(r["error"].as_str().unwrap().contains("apart"), "{r}");

    let expected = {
        let by_reader = dir.path().join("reader");
        let kit = archives().join("history/vault.kit").display().to_string();
        let mut a = args(&case, &by_reader, "--key-file");
        *a.last_mut().unwrap() = kit;
        let r = Command::new(reader())
            .arg("restore")
            .args(a)
            .output()
            .unwrap();
        assert!(r.status.success());
        restored(&by_reader)
    };
    // What has its final name is whole.
    let whole = |least: usize| {
        let mut now = restored(&out);
        let parts = now.len();
        now.retain(|name, _| !name.contains(".drive-partial-"));
        for (name, data) in &now {
            assert_eq!(expected.get(name), Some(data), "{name}");
        }
        assert!(now.len() >= least, "{:?}", now.keys());
        parts - now.len()
    };
    let resume = ["--kit-passphrase-file".to_string(), pass.clone()];
    let (code, r) = drive(&desk, "start", &start);
    assert_eq!(code, 0, "{r}");
    assert_eq!(desk.d.expect_exit(), 87);
    assert_eq!(whole(0), 1);
    desk.d.restart("restore-after-a-file");
    until(&desk, "needsPassphrase");
    assert_eq!(desk.ok(&["status"])["restore"], "needsPassphrase");
    drive(&desk, "resume", &resume);
    assert_eq!(desk.d.expect_exit(), 87);
    whole(1);
    // The disk with the folder is away: no other folder takes its place.
    let away = dir.path().join("away");
    fs::rename(&out, &away).unwrap();
    desk.d.restart("");
    until(&desk, "needsPassphrase");
    drive(&desk, "resume", &resume);
    let r = until(&desk, "blocked");
    assert!(r["reason"].as_str().unwrap().contains("not there"), "{r}");
    assert!(!out.exists());
    fs::rename(&away, &out).unwrap();
    // A lock takes the opened vault away.
    desk.ok(&["lock"]);
    let (code, r) = drive(&desk, "resume", &[]);
    assert!(
        code != 0 && r["error"].as_str().unwrap().contains("passphrase"),
        "{r}"
    );
    let (code, r) = drive(&desk, "resume", &[&resume[..], &["--wait".into()]].concat());
    assert_eq!((code, &r["state"]), (0, &json!("complete")), "{r}");
    assert_eq!(restored(&out), expected);
    // The answer outlives the daemon.
    desk.d.restart("");
    let r = until(&desk, "complete");
    assert_eq!(
        (&r["outcome"]["code"], &r["filesDone"]),
        (&json!(0), &r["files"]),
        "{r}"
    );

    let kept = every_stored_byte(&dir.path().join("device/state"));
    let phrase = fs::read_to_string(&pass).unwrap();
    assert!(!contains(&kept, phrase.trim().as_bytes()));
    assert!(!contains(&kept, b"AGE-SECRET-KEY"));
    assert!(!contains(&kept, b"large.bin"));
}

/// A damaged vault, then a second copy that has what was missing; and a
/// cancel in the middle of a file.
#[test]
fn an_incomplete_restore_goes_on_with_another_copy() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = empty_desk(dir.path(), "");
    let out = dir.path().join("restored");
    let case = vault(
        "damage-missing-object/vault.kit",
        "damage-missing-object/store",
        &["--wait"],
    );
    let (code, r) = drive(&desk, "start", &args(&case, &out, "--kit"));
    assert_eq!((code, &r["state"]), (20, &json!("incomplete")), "{r}");
    assert!(!out.join("Photos/large.bin").exists());
    let store = |s: &str| archives().join(s).display().to_string();
    let more = [
        "--source".to_string(),
        store("damage-missing-object/store"),
        "--source".into(),
        store("history/store"),
        "--wait".into(),
    ];
    let (code, r) = drive(&desk, "resume", &more);
    assert_eq!((code, &r["state"]), (0, &json!("complete")), "{r}");
    let digest = drive_archive::Digest::of(&fs::read(out.join("Photos/large.bin")).unwrap());
    let want = "d7d402103b448ecb7527172828ed91ddfe34035dc02c473d2e9d6ee230b8295b";
    assert_eq!(digest.hex(), want);

    let out = dir.path().join("canceled");
    let case = vault("history/vault.kit", "history/store", &[]);
    let hold = dir.path().join("hold");
    desk.d
        .restart(&format!("hold-restore-in-a-file={}", hold.display()));
    let (code, r) = drive(&desk, "start", &args(&case, &out, "--kit"));
    assert_eq!(code, 0, "{r}");
    common::until("the restore begins", || hold.exists());
    assert!(restored(&out).keys().any(|k| k.contains(".drive-partial-")));
    desk.ok(&["restore-recovered", "cancel"]);
    fs::remove_file(&hold).unwrap();
    let part = || restored(&out).keys().any(|k| k.contains(".drive-partial-"));
    common::until("no part is left", || !part());
    assert!(desk
        .refused(&["restore-recovered", "resume"])
        .contains("no restore"));
}

/// The credentials of a bucket are never on the disk: after a restart the
/// daemon asks for them.
#[test]
fn a_restore_from_a_bucket_asks_for_its_credentials_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let Some(s3) = S3Server::start(dir.path()) else {
        skip("DRIVE_TEST_S3FS is not set");
        return;
    };
    let copied = Command::new("cp")
        .arg("-r")
        .arg(archives().join("history/store"))
        .arg(s3.bucket("old").join("vault"))
        .status();
    assert!(copied.unwrap().success());
    let mut desk = empty_desk(dir.path(), "");
    let out = dir.path().join("restored").display().to_string();
    let kit = archives().join("history/vault.kit").display().to_string();
    let storage = [
        "--source",
        "s3://old/vault",
        "--endpoint",
        &s3.endpoint,
        "--region",
        "us-east-1",
        "--profile",
        "drill",
    ];
    let envs = [
        ("AWS_SHARED_CREDENTIALS_FILE", &s3.credentials as &Path),
        ("AWS_CONFIG_FILE", Path::new("/nonexistent")),
    ];
    let start = ["restore-recovered", "start", "--kit", &kit, "--check"];
    let (code, r) = desk.d.cli_env(&[&start[..], &storage].concat(), &envs);
    assert_eq!((code, &r["state"]), (0, &json!("checked")), "{r}");
    assert!(desk
        .refused(&["restore-recovered", "resume"])
        .contains("folder"));
    let kept = every_stored_byte(&dir.path().join("device/state"));
    assert!(contains(&kept, b"old/vault") && !contains(&kept, S3_SECRET.as_bytes()));
    desk.d.restart("");
    until(&desk, "needsKeys");
    let resume = ["restore-recovered", "resume", "--output", &out];
    assert!(desk.refused(&resume).contains("credentials"));
    let (code, r) = desk
        .d
        .cli_env(&[&resume[..], &storage, &["--wait"]].concat(), &envs);
    assert_eq!((code, &r["state"]), (0, &json!("complete")), "{r}");
    assert_eq!(r["filesDone"], r["files"]);
}
