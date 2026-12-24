//! Writer and reader together: sparse reads, rollback refusal, name
//! collisions, upload preflight and restore resume.

use std::fs;
use std::path::{Path, PathBuf};

use drive_archive::catalog::KeyRing;
use drive_archive::kit::Kit;
use drive_archive::layout;
use drive_writer::state::DeviceState;
use drive_writer::upload::NativeUpload;
use drive_writer::{create_vault, Session};

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("roundtrip")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

struct Vault {
    dir: PathBuf,
    session: Session,
    kit: Kit,
    state_json: Vec<u8>,
}

fn vault(name: &str) -> Vault {
    let dir = scratch(name);
    let created = create_vault(&dir.join("store"), "test").unwrap();
    let state_json = serde_json::to_vec(&created.state).unwrap();
    let mut session = drive_writer::open(&dir.join("store"), created.state).unwrap();
    session.segment_bytes = 64 * 1024;
    session.window_bytes = 4096;
    Vault {
        dir,
        session,
        kit: created.kit,
        state_json,
    }
}

#[test]
fn sparse_reads_verify_each_window() {
    let mut v = vault("sparse");
    let data = pattern(200_000);
    fs::write(v.dir.join("video.bin"), &data).unwrap();
    v.session.upload(&v.dir.join("video.bin"), "/").unwrap();
    let s = &v.session;
    let id = s.catalog.lookup("/video.bin").unwrap();
    let digest = s.catalog.nodes[&id]
        .current_version()
        .unwrap()
        .manifest_digest;
    let m = &s.archive.manifests[&digest];
    let mut ring = KeyRing::default();
    ring.recovery
        .push((1, v.kit.recovery_identity.clone_identity()));
    let key = s.archive.version_key(m, &ring).unwrap();
    let secret = m.manifest.open_secret(&key).unwrap();
    for (offset, len) in [
        (0u64, 10u64),
        (4095, 2),
        (65_530, 20),
        (130_000, 50_000),
        (199_990, 10),
    ] {
        let got = s.archive.read_range(m, &secret, &key, offset, len).unwrap();
        assert_eq!(
            got,
            &data[offset as usize..(offset + len) as usize],
            "range {offset}+{len}"
        );
    }
    assert!(s.archive.read_range(m, &secret, &key, 199_995, 10).is_err());

    // A changed window hash index makes the window fail before any byte is
    // returned.
    let mut bad = secret.clone();
    bad.window_hashes[32 * 20] ^= 1;
    let window_20 = 20 * 4096;
    assert!(s.archive.read_range(m, &bad, &key, window_20, 5).is_err());
    assert!(s.archive.read_range(m, &bad, &key, 0, 5).is_ok());
}

#[test]
fn a_smaller_head_is_refused() {
    let mut v = vault("rollback");
    v.session.mkdir("/a").unwrap();
    v.session.mkdir("/b").unwrap();
    let state = serde_json::to_vec(&v.session.state).unwrap();
    // Remove the newest revision from the store.
    let vault_id = v.session.state.vault();
    let records = v.dir.join("store").join(layout::records_prefix(&vault_id));
    let head = v.session.head().0;
    for e in fs::read_dir(&records).unwrap() {
        let path = e.unwrap().path();
        let bytes = fs::read(&path).unwrap();
        if let Ok(rev) = drive_archive::model::Revision::open(&bytes) {
            if rev.revision.number == head {
                fs::remove_file(&path).unwrap();
            }
        }
    }
    let st: DeviceState = serde_json::from_slice(&state).unwrap();
    let err = drive_writer::open(&v.dir.join("store"), st).err().unwrap();
    assert!(err.message.contains("security warning"), "{}", err.message);
    // A new device trusts what it receives first.
    let fresh: DeviceState = serde_json::from_slice(&v.state_json).unwrap();
    assert!(drive_writer::open(&v.dir.join("store"), fresh).is_ok());
}

#[test]
fn collisions_and_preflight() {
    let mut v = vault("names");
    v.session.mkdir("/Docs").unwrap();
    assert!(v
        .session
        .mkdir("/docs")
        .unwrap_err()
        .message
        .contains("collision"));
    assert!(v.session.mkdir("/Docs").is_err());
    assert!(v.session.mkdir("/x/y").is_err());

    // One source folder that holds file.txt and FILE.txt brings both.
    let src = v.dir.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("file.txt"), b"lower").unwrap();
    fs::write(src.join("FILE.txt"), b"upper").unwrap();
    std::os::unix::fs::symlink("/etc/passwd", src.join("link")).unwrap();
    let report = v.session.upload(&src, "/Docs").unwrap();
    assert_eq!(report.files, 2);
    assert_eq!(
        report.skipped.len(),
        1,
        "the link is skipped and never followed"
    );
    // A later single upload of a colliding name is a collision.
    fs::write(v.dir.join("File.txt"), b"third").unwrap();
    assert!(v
        .session
        .upload(&v.dir.join("File.txt"), "/Docs/src")
        .unwrap_err()
        .message
        .contains("collision"));
    // The same name becomes a new version.
    fs::write(v.dir.join("file.txt"), b"lower v2").unwrap();
    let r = v
        .session
        .upload(&v.dir.join("file.txt"), "/Docs/src")
        .unwrap();
    assert_eq!(r.new_versions, 1);

    // A source name that is not valid UTF-8 stops preflight.
    let bad = v.dir.join("bad");
    fs::create_dir_all(&bad).unwrap();
    let name = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(&[b'x', 0xff]);
    fs::write(bad.join(name), b"?").unwrap();
    assert!(v
        .session
        .upload(&bad, "/")
        .unwrap_err()
        .message
        .contains("not valid UTF-8"));
}

#[test]
fn moves_cannot_make_cycles_and_trash_restores() {
    let mut v = vault("moves");
    v.session.mkdir("/a").unwrap();
    v.session.mkdir("/a/b").unwrap();
    assert!(v.session.move_to("/a", "/a/b").is_err());
    v.session.trash("/a/b").unwrap();
    assert!(v.session.resolve("/a/b").is_err());
    v.session.restore_from_trash("/a/b").unwrap();
    assert!(v.session.resolve("/a/b").is_ok());
}

#[test]
fn restore_resumes_from_durable_segments() {
    let mut v = vault("resume");
    let data = pattern(300_000);
    fs::write(v.dir.join("big.bin"), &data).unwrap();
    v.session.upload(&v.dir.join("big.bin"), "/").unwrap();
    let kit_path = v.dir.join("vault.kit");
    fs::write(&kit_path, v.kit.render(None, None)).unwrap();
    let common = drive_recover::CommonOptions {
        key_file: kit_path,
        sources: vec![v.dir.join("store").display().to_string()],
        ..Default::default()
    };
    let opened = drive_recover::open(&common).unwrap();
    let out = v.dir.join("out");
    let opts = drive_recover::restore::RestoreOptions {
        output: out.clone(),
        path: None,
        version_revision: None,
        current_only: false,
        include_trash: false,
        include_system: false,
        collision: drive_recover::destnames::CollisionPolicy::Skip,
        windows_names: false,
        salvage: false,
    };
    let (report, outcomes) = drive_recover::restore::restore(&opened, &opts);
    assert!(outcomes.items.is_empty(), "{:?}", outcomes.items);
    assert_eq!(report.written_files, 1);
    assert_eq!(fs::read(out.join("big.bin")).unwrap(), data);

    // Simulate a power loss after two durable segments: the final file and
    // its done line are gone, a partial file and the segment lines remain.
    let journal_path = out.join(".drive-restore/journal");
    let journal = fs::read_to_string(&journal_path).unwrap();
    let key = journal
        .lines()
        .find(|l| l.starts_with("seg "))
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .to_string();
    let version_hex = key.rsplit(':').next().unwrap().to_string();
    let kept: Vec<&str> = journal
        .lines()
        .filter(|l| !(l.starts_with("done ") && l.contains(&key)))
        .filter(|l| {
            !(l.starts_with(&format!("seg {key} "))
                && !l.starts_with(&format!("seg {key} 0 "))
                && !l.starts_with(&format!("seg {key} 1 ")))
        })
        .collect();
    fs::write(&journal_path, kept.join("\n") + "\n").unwrap();
    fs::remove_file(out.join("big.bin")).unwrap();
    let mut partial = data[..2 * 64 * 1024].to_vec();
    partial.extend_from_slice(b"bytes after the durable point that a crash left");
    fs::write(out.join(format!(".drive-partial-{version_hex}")), partial).unwrap();

    let (report, outcomes) = drive_recover::restore::restore(&opened, &opts);
    assert!(outcomes.items.is_empty(), "{:?}", outcomes.items);
    assert_eq!(report.written_files, 1);
    assert_eq!(fs::read(out.join("big.bin")).unwrap(), data);
    assert!(!out.join(format!(".drive-partial-{version_hex}")).exists());

    // A second run changes nothing.
    let (report, _) = drive_recover::restore::restore(&opened, &opts);
    assert_eq!(report.changes(), 0);
    assert_eq!(report.unchanged, 1);
}

/// A source that does not open is a finding, and the others still restore.
#[test]
fn one_unreadable_source_does_not_stop_the_reader() {
    use drive_recover::outcome::Outcome;
    let mut v = vault("sources");
    fs::write(v.dir.join("a.txt"), b"a").unwrap();
    v.session.upload(&v.dir.join("a.txt"), "/").unwrap();
    let kit = v.dir.join("vault.kit");
    fs::write(&kit, v.kit.render(None, None)).unwrap();
    let store = v.dir.join("store").display().to_string();
    let gone = v.dir.join("gone").display().to_string();
    let mut common = drive_recover::CommonOptions {
        key_file: kit,
        sources: vec![gone.clone(), store],
        ..Default::default()
    };
    let opened = drive_recover::open(&common).unwrap();
    assert!(opened.catalog.lookup("/a.txt").is_some());
    let found: Vec<Outcome> = opened.outcomes.items.iter().map(|(o, _)| *o).collect();
    assert!(
        !found.is_empty() && found.iter().all(|o| *o == Outcome::InsufficientAccess),
        "{found:?}"
    );
    common.sources = vec![gone];
    let none = drive_recover::open(&common).err().unwrap();
    assert_eq!(none.exit_code(), 11);
}

fn local(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_drive-local"))
        .current_dir(dir)
        .args(["--store", "store", "--state", "device.state"])
        .args(["--unlock-file", "unlock", "--unlock-work-factor", "10"])
        .args(args)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    (
        out.status.success(),
        text + &String::from_utf8_lossy(&out.stderr),
    )
}

/// The device keeps the kit until a saved copy passed the test.
#[test]
fn a_lost_kit_file_can_be_saved_again_until_one_is_tested() {
    let dir = scratch("kept-kit");
    fs::write(dir.join("unlock"), "local passphrase\n").unwrap();
    let (ok, said) = local(&dir, &["create", "--kit-out", "a.kit"]);
    assert!(ok, "{said}");
    let kept = fs::read(dir.join("device.state.kit")).unwrap();
    assert!(!String::from_utf8_lossy(&kept).contains("AGE-SECRET-KEY"));
    fs::remove_file(dir.join("a.kit")).unwrap();
    let (ok, said) = local(&dir, &["status"]);
    assert!(ok && said.contains("export-kit"), "{said}");
    let (ok, said) = local(&dir, &["export-kit", "--kit-out", "b.kit"]);
    assert!(ok, "{said}");
    let (ok, said) = local(&dir, &["verify-kit", "--kit", "b.kit"]);
    assert!(ok && said.contains("recovery is ready"), "{said}");
    assert!(!dir.join("device.state.kit").exists());
    let (ok, said) = local(&dir, &["export-kit", "--kit-out", "c.kit"]);
    assert!(!ok && said.contains("keeps no copy"), "{said}");
}
