//! Restores into a folder that already holds something, and into one that
//! cannot take everything.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use drive_recover::restore::{write_name_map, MapEntry, NAME_MAP};
use serde_json::Value;

const HISTORY: [&str; 6] = [
    "restore",
    "--key-file",
    "archives/history/vault.kit",
    "--source",
    "archives/history/store",
    "--output",
];

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("restore")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs a restore of the history archive; gives the exit code, standard
/// output and standard error.
fn restore(out: &Path, extra: &[&str]) -> (i32, String, String) {
    let r = Command::new(env!("CARGO_BIN_EXE_drive-recover"))
        .args(HISTORY)
        .arg(out)
        .args(extra)
        .current_dir(fixtures())
        .output()
        .unwrap();
    (
        r.status.code().unwrap(),
        String::from_utf8_lossy(&r.stdout).into_owned(),
        String::from_utf8_lossy(&r.stderr).into_owned(),
    )
}

#[test]
fn a_restored_file_that_was_changed_is_not_called_unchanged() {
    let out = scratch("changed");
    assert_eq!(restore(&out, &[]).0, 0);
    let large = out.join("Photos/large.bin");
    let good = fs::read(&large).unwrap();
    fs::write(&large, b"").unwrap();
    let (code, said, _) = restore(&out, &[]);
    assert_eq!(code, 30, "{said}");
    assert!(said.contains("--collision overwrite replaces it"), "{said}");
    assert!(fs::read(&large).unwrap().is_empty());
    // The same size with other bytes is a change as well.
    fs::write(&large, vec![0; good.len()]).unwrap();
    assert_eq!(restore(&out, &[]).0, 30);
    let (code, said, _) = restore(&out, &["--collision", "overwrite"]);
    assert_eq!(code, 0, "{said}");
    assert_eq!(fs::read(&large).unwrap(), good);
}

#[test]
fn a_newer_state_follows_the_collision_policy_in_the_same_folder() {
    let newest = scratch("newest");
    assert_eq!(restore(&newest, &["--current-only"]).0, 0);
    let new = fs::read(newest.join("Documents/notes.md")).unwrap();
    for (policy, code) in [("skip", 30), ("overwrite", 0), ("keep-both", 0)] {
        let out = scratch(policy);
        assert_eq!(restore(&out, &["--revision", "15", "--current-only"]).0, 0);
        let notes = out.join("Documents/notes.md");
        let old = fs::read(&notes).unwrap();
        assert_ne!(old, new);
        let (got, said, _) = restore(&out, &["--current-only", "--collision", policy]);
        assert_eq!(got, code, "{policy}: {said}");
        let beside = out.join("Documents/notes ~1.md");
        match policy {
            "skip" => {
                assert!(said.contains("skipped by the collision policy"), "{said}");
                assert_eq!(fs::read(&notes).unwrap(), old);
            }
            "overwrite" => assert_eq!(fs::read(&notes).unwrap(), new),
            _ => {
                assert_eq!(fs::read(&notes).unwrap(), old);
                assert_eq!(fs::read(&beside).unwrap(), new);
                // A third run finds its own file again.
                let (got, said, _) = restore(&out, &["--current-only", "--collision", policy]);
                assert_eq!(got, 0, "{said}");
                assert!(!out.join("Documents/notes ~2.md").exists());
            }
        }
        assert_eq!(beside.exists(), policy == "keep-both");
    }
}

#[test]
fn a_folder_that_refuses_writes_makes_the_restore_incomplete() {
    let out = scratch("refused");
    let dir = out.join("Documents");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let (code, said, _) = restore(&out, &[]);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(code, 30, "{said}");
    assert!(said.contains("destination problem"), "{said}");
    assert!(said.contains("incomplete restore"), "{said}");
    assert!(out.join("Photos/large.bin").exists());
}

#[test]
fn progress_goes_to_standard_error() {
    let out = scratch("progress");
    let (code, said, progress) = restore(&out, &["--current-only"]);
    assert_eq!(code, 0);
    assert!(progress.contains("reading 24 records"), "{progress}");
    assert!(progress.contains("restoring 4 files, "), "{progress}");
    assert!(progress.contains("bytes are free"), "{progress}");
    assert!(progress.contains("Stopping is safe"), "{progress}");
    assert!(!said.contains("Stopping is safe"), "{said}");
}

/// Needs a file system of its own, in a user namespace.
#[test]
fn a_full_disk_ends_the_restore_and_the_same_command_goes_on() {
    let out = scratch("full");
    let script = r#"
        set -u
        mount -t tmpfs -o size=1m none "$1" || exit 99
        head -c 900k /dev/zero > "$1/filler"
        out="$1"; shift
        "$@" "$out"; echo "exit $?"
        "$@" "$out" --ignore-space; echo "exit $?"
        rm "$out/filler"
        "$@" "$out"; echo "exit $?"
    "#;
    let r = Command::new("unshare")
        .args(["-rm", "sh", "-c", script, "sh"])
        .arg(&out)
        .arg(env!("CARGO_BIN_EXE_drive-recover"))
        .args(HISTORY)
        .current_dir(fixtures())
        .output();
    let r = match r {
        Ok(r) if r.status.code() == Some(0) => r,
        _ => {
            eprintln!("skipped: no user namespaces here");
            return;
        }
    };
    let said = String::from_utf8_lossy(&r.stdout);
    let runs: Vec<&str> = said.split("\nexit ").collect();
    assert_eq!(runs.len(), 4, "{said}");
    assert!(runs[0].contains("--ignore-space"), "{said}");
    assert!(runs[1].starts_with("31"), "{said}");
    assert_eq!(runs[1].matches("the disk is full").count(), 2, "{said}");
    assert!(runs[1].contains("run the same command again"), "{said}");
    assert!(runs[2].starts_with("30"), "{said}");
    assert!(runs[2].contains("outcome: complete"), "{said}");
    assert!(runs[3].starts_with('0'), "{said}");
}

#[test]
fn the_name_map_follows_the_files_and_replaces_no_other_file() {
    let dir = &scratch("name-map");
    let entry = |path: &str, name: &str| MapEntry {
        written_path: path.into(),
        original_name: name.as_bytes().to_vec(),
        reason: "test".into(),
        original_location: None,
    };
    let set = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    let names = || -> Vec<(String, String)> {
        let map: Value = serde_json::from_slice(&fs::read(dir.join(NAME_MAP)).unwrap()).unwrap();
        let text = |v: &Value| v.as_str().unwrap().to_string();
        let list = map["entries"].as_array().unwrap().iter();
        list.map(|e| (text(&e["writtenPath"]), text(&e["originalName"])))
            .collect()
    };
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    write_name_map(dir, &[], &set(&["plain"])).unwrap();
    assert!(!dir.join(NAME_MAP).exists());
    let both = [entry("a", "a:"), entry("b", "b:")];
    write_name_map(dir, &both, &set(&["a", "b"])).unwrap();

    // `a` failed this time, so its earlier file and entry stay; `b` was
    // written under its own name.
    write_name_map(dir, &[entry("a", "a?")], &set(&["b"])).unwrap();
    assert_eq!(names(), [pair("a", "a:")]);
    write_name_map(dir, &[entry("a", "a?")], &set(&["a"])).unwrap();
    assert_eq!(names(), [pair("a", "a?")]);

    for other in ["my notes", "{\"format\":\"mine\"}"] {
        fs::write(dir.join(NAME_MAP), other).unwrap();
        write_name_map(dir, &[], &set(&["a"])).unwrap();
        assert!(write_name_map(dir, &[entry("a", "a:")], &set(&["a"])).is_err());
        assert_eq!(fs::read_to_string(dir.join(NAME_MAP)).unwrap(), other);
    }
}

#[test]
fn a_file_of_the_owner_with_the_name_of_the_name_map_stays() {
    let out = scratch("foreign-map");
    fs::write(out.join(NAME_MAP), "my notes").unwrap();
    let (code, said, _) = restore(&out, &[]);
    assert_eq!(code, 31, "{said}");
    assert!(said.contains("is left as it is"), "{said}");
    assert_eq!(fs::read_to_string(out.join(NAME_MAP)).unwrap(), "my notes");
    assert!(out.join("Documents/notes.md").exists());
    // A restore that maps no name has nothing to say about it.
    let out = scratch("foreign-map-unused");
    fs::write(out.join(NAME_MAP), "my notes").unwrap();
    assert_eq!(restore(&out, &["--current-only"]).0, 0);
}

#[test]
fn reading_goes_on_when_one_source_does_not_open() {
    let out = scratch("one-source-gone");
    let gone = scratch("sources").join("absent");
    let gone = gone.to_str().unwrap();
    let (code, said, _) = restore(&out, &["--source", gone]);
    assert_eq!(code, 11, "{said}");
    assert!(said.contains(gone), "{said}");
    assert!(out.join("Photos/large.bin").exists());
    // With no source that opens, nothing is read.
    let r = Command::new(env!("CARGO_BIN_EXE_drive-recover"))
        .args(["inspect", "--key-file", "archives/history/vault.kit"])
        .args(["--source", gone])
        .current_dir(fixtures())
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(11));
}

#[test]
fn long_paths_are_reported_before_the_first_file() {
    let deep = scratch("long").join("d".repeat(120)).join("e".repeat(120));
    let (code, said, early) = restore(&deep, &["--current-only", "--windows-names"]);
    assert_eq!(code, 0, "{said}");
    let warning = "warning: path longer than 260 characters: Documents/notes.md";
    assert!(said.contains(warning), "{said}");
    let begin = early.find("bytes are free").expect("the start");
    assert!(early.find(warning).is_some_and(|at| at < begin), "{early}");
    assert!(deep.join("Documents/notes.md").exists());
    // Where the probe showed that such paths work, there is no warning.
    let other = scratch("long-ok")
        .join("d".repeat(120))
        .join("e".repeat(120));
    let (code, said, early) = restore(&other, &["--current-only"]);
    assert_eq!(code, 0, "{said}");
    assert!(!said.contains(warning) && !early.contains(warning));
}

#[test]
fn an_entry_of_the_trash_is_selected_by_its_path() {
    let path = ["--path", "/Photos/final report.txt"];
    let out = scratch("trashed-path");
    let (code, said, _) = restore(&out, &path);
    assert_eq!(code, 2, "{said}");
    assert!(said.contains("add --include-trash"), "{said}");
    assert!(fs::read_dir(&out).unwrap().next().is_none());
    let mut args = path.to_vec();
    args.extend(["--include-trash", "--current-only"]);
    assert_eq!(restore(&out, &args).0, 0);
    assert!(out.join("Restored trash/final report.txt").exists());
    assert!(!out.join("final report.txt").exists());
    let out = scratch("trashed-version");
    args.pop();
    args.extend(["--version", "8"]);
    assert_eq!(restore(&out, &args).0, 0);
    let version = out.join("Restored trash/final report (rev 8).txt");
    assert_eq!(fs::read(version).unwrap(), b"report version 1\n");
    let left = fs::read_dir(out.join("Restored trash")).unwrap().count();
    assert_eq!(left, 1);
}
