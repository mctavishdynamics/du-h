//! The time of a restore grows with the vault and not with its square.
//!
//! The full measurement takes some minutes, so it runs on request:
//!
//!   SCALE=20000 SCALE_DIR=/dev/shm cargo test --release -p drive-writer --test scale -- --nocapture
//!
//! SCALE_DIR names a folder in memory. On a disk, the wait until each file is
//! safe hides the work of the reader.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use drive_archive::layout;
use drive_archive::model::{OpKind, Operation};
use drive_archive::{Digest, Id};
use drive_writer::create_vault;

/// A vault with about `n` folders and `n` revisions, one change in each. Every
/// tenth change adds a file or a version instead of a folder.
fn vault(dir: &Path, n: usize) {
    let store = dir.join("store");
    let made = create_vault(&store, "scale").unwrap();
    std::fs::write(dir.join("vault.kit"), made.kit.render(None, None)).unwrap();
    let s = drive_writer::open(&store, made.state).unwrap();
    let vault = s.state.vault();
    let (mut number, mut digest) = s.head();
    let mut folders = vec![s.state.root()];
    let mut file = None;
    for i in 0..n {
        let mut staged = Vec::new();
        let mut op;
        if i % 10 == 9 {
            let v = s
                .stage_bytes(format!("text {i}\n").as_bytes(), 0, "")
                .unwrap();
            op = match file.take() {
                Some(node) => Operation::new(OpKind::AddVersion, node),
                None => {
                    let node = Id::random();
                    file = Some(node);
                    let mut op = Operation::new(OpKind::CreateFile, node);
                    op.parent_id = Some(folders[i % folders.len()]);
                    op.name = Some(format!("file {i}.txt").into_bytes());
                    op
                }
            };
            op.version_id = Some(v.version_id);
            op.manifest_digest = Some(v.manifest_digest);
            staged.push(v);
        } else {
            let node = Id::random();
            op = Operation::new(OpKind::CreateFolder, node);
            // Half of them are in the root, the others deeper.
            let parent = if i % 2 == 0 { 0 } else { i % folders.len() };
            op.parent_id = Some(folders[parent]);
            op.name = Some(format!("folder {i}").into_bytes());
            folders.push(node);
        }
        let device = s.state.device();
        let key = &s.keys.device;
        let bytes = s.sign_revision(number, digest, vec![op], &staged, None, key, device);
        s.store
            .put(&layout::new_record_key(&vault), &bytes)
            .unwrap();
        number += 1;
        digest = Digest::of(&bytes);
    }
}

fn reader() -> PathBuf {
    let release = if cfg!(debug_assertions) {
        None
    } else {
        Some("--release")
    };
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let ok = Command::new(cargo)
        .args(["build", "--quiet", "-p", "drive-recover"])
        .args(release)
        .status();
    assert!(ok.unwrap().success());
    let exe = std::env::current_exe().unwrap();
    let folder = exe.ancestors().find(|d| d.join("drive-recover").is_file());
    folder.expect("the reader is built").join("drive-recover")
}

/// The time of a first restore and of the same command again.
fn restore(dir: &Path) -> (Duration, Duration) {
    let once = || {
        let started = Instant::now();
        let out = Command::new(reader_path())
            .args(["restore", "--key-file"])
            .arg(dir.join("vault.kit"))
            .arg("--source")
            .arg(dir.join("store"))
            .arg("--output")
            .arg(dir.join("out"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        started.elapsed()
    };
    (once(), once())
}

fn reader_path() -> &'static Path {
    static PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    PATH.get_or_init(reader)
}

#[test]
fn a_restore_of_twice_the_vault_takes_about_twice_the_time() {
    let full = std::env::var("SCALE").ok().map(|n| n.parse().unwrap());
    let n: usize = full.unwrap_or(1500);
    reader_path();
    let top = std::env::var_os("SCALE_DIR")
        .map_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")), PathBuf::from);
    let top = top.join(format!("drive-scale-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let mut times = Vec::new();
    for size in [n / 2, n] {
        let dir = top.join(size.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        vault(&dir, size);
        let (first, again) = restore(&dir);
        println!("{size} revisions: restore {first:?}, the same again {again:?}");
        times.push((first, again));
    }
    let _ = std::fs::remove_dir_all(&top);
    // A square would give four. The allowance is for a busy computer.
    let ratio = |a: Duration, b: Duration| b.as_secs_f64() / a.as_secs_f64();
    let (a, b) = (ratio(times[0].0, times[1].0), ratio(times[0].1, times[1].1));
    println!("twice the size takes {a:.2} and {b:.2} times as long");
    assert!(a < 3.0 && b < 3.0, "{a:.2} and {b:.2} times as long");
}
