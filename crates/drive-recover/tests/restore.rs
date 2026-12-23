//! Restores into a folder that already holds something, and into one that
//! cannot take everything.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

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
