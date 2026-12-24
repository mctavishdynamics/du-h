//! Moving in: from a folder of another drive, with a dry run and a
//! comparison (Migration), and from the archive of a vault that was lost,
//! with its versions (RecoveredImport). Needs DRIVE_TEST_DATABASE_URL.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use common::*;
use serde_json::{json, Value};

fn world() -> Option<World> {
    let w = World::new();
    if w.is_none() {
        skip("DRIVE_TEST_DATABASE_URL is not set");
    }
    w
}

fn read_only(dir: &Path, on: bool) {
    let mode = if on { 0o555 } else { 0o755 };
    let mut open = vec![dir.to_path_buf()];
    while let Some(d) = open.pop() {
        fs::set_permissions(&d, fs::Permissions::from_mode(mode)).unwrap();
        for e in fs::read_dir(&d).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                open.push(e.path());
            }
        }
    }
}

/// What a comparison names, each as `what path`.
fn differences(desk: &Desk, args: &[&str], code: i32) -> Vec<String> {
    let mut all = vec!["compare"];
    all.extend(args);
    let (got, r) = desk.d.cli(&all);
    assert_eq!(got, code, "{r}");
    let list = r["differences"].as_array().unwrap().iter();
    let text = |v: &Value| v.as_str().unwrap().to_string();
    list.map(|d| format!("{} {}", text(&d["what"]), text(&d["path"])))
        .collect()
}

/// From a folder that nobody may write to: a dry run, an import that is cut
/// in the middle, a change by another device, a comparison that names it,
/// and a second import that repairs it.
#[test]
fn everything_of_another_drive_arrives_or_is_named() {
    let Some(w) = world() else { return };
    let mut desk = Desk::new(&w);
    let old = PathBuf::from(desk.folder("old"));
    fs::create_dir_all(old.join("Photos/2020/empty")).unwrap();
    let mut files = std::collections::BTreeMap::new();
    for (name, size) in [
        ("letter.txt", 700),
        ("Photos/a.jpg", 1_300_000),
        ("Photos/2020/b.jpg", 40_000),
        ("Photos/2020/none", 0),
    ] {
        let data = sample(size, name);
        fs::write(old.join(name), &data).unwrap();
        files.insert(name.to_string(), data);
    }
    let (from, to) = (desk.at("old"), "/Moved/Old drive");
    read_only(&old, true);

    let r = desk.ok(&["import", &from, to, "--dry-run"]);
    assert_eq!((&r["new"], &r["folders"]), (&json!(4), &json!(3)), "{r}");
    assert_eq!(r["bytes"], 1_340_700);
    assert!(desk.ok(&["ls", "/"])["entries"]
        .as_array()
        .unwrap()
        .is_empty());
    // Nothing to compare with is no answer to the question.
    assert_eq!(desk.d.cli(&["compare", &from, to]).0, 2);

    // The daemon dies when the folders exist and no job does.
    desk.d.restart("after-folders");
    desk.unlock();
    let (code, _) = desk.d.cli(&["import", &from, to]);
    assert_ne!(code, 0);
    assert_eq!(desk.d.expect_exit(), 87);
    desk.d.restart("");
    desk.unlock();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while desk.d.cli(&["compare", &from, to, "--full"]).0 != 0 {
        assert!(std::time::Instant::now() < end, "it did not go on");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    // The same again sends nothing.
    let r = desk.ok(&["import", &from, to]);
    assert_eq!((&r["jobs"], &r["unchanged"]), (&json!([]), &json!(4)));

    // Another device deletes one file and changes another, which keeps its
    // size and its time.
    let mut other = desk.session(&w);
    other.trash(&format!("{to}/letter.txt")).unwrap();
    let id = other.resolve(&format!("{to}/Photos/2020/b.jpg")).unwrap();
    let time = {
        let v = other.catalog.nodes[&id].current_version().unwrap();
        other.version_facts(v).unwrap()
    };
    let staged = other
        .stage_bytes(
            &sample(40_000, "changed"),
            mtime(&old.join("Photos/2020/b.jpg")),
            "b",
        )
        .unwrap();
    assert_eq!(time.2, 40_000);
    let kind = drive_archive::model::OpKind::AddVersion;
    let mut op = drive_archive::model::Operation::new(kind, id);
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    other.commit(vec![op], &[staged]).unwrap();
    assert_eq!(differences(&desk, &[&from, to], 1), ["onlyHere letter.txt"]);
    let full = ["content Photos/2020/b.jpg", "onlyHere letter.txt"];
    assert_eq!(differences(&desk, &[&from, to, "--full"], 1), full);

    // The last changes of the old place come with the same command.
    read_only(&old, false);
    let newer = sample(40_001, "newer");
    fs::write(old.join("Photos/2020/b.jpg"), &newer).unwrap();
    files.insert("Photos/2020/b.jpg".into(), newer);
    desk.ok(&["import", &from, to, "--wait"]);
    assert!(differences(&desk, &[&from, to, "--full"], 0).is_empty());

    // What cannot come along is named, and is a difference.
    std::os::unix::fs::symlink("letter.txt", old.join("link")).unwrap();
    let r = desk.ok(&["import", &from, to, "--dry-run"]);
    assert_eq!(r["skipped"].as_array().unwrap().len(), 1);
    assert_eq!(differences(&desk, &[&from, to], 1), ["leftOut link"]);
    desk.ok(&["mkdir", &format!("{to}/More")]);
    let both = ["leftOut link", "onlyInVault More/"];
    let mut found = differences(&desk, &[&from, to], 1);
    found.sort();
    assert_eq!(found, both);

    let kit = PathBuf::from(desk.at("kit"));
    for out in [Some(restore_all(&w, &kit)), restore_all_with_go(&w, &kit)] {
        let Some(out) = out else { continue };
        let all = restored(&out.join(&to[1..]));
        for (name, data) in &files {
            assert_eq!(all.get(name), Some(data), "{name}");
        }
        assert!(out.join(&to[1..]).join("Photos/2020/empty").is_dir());
    }
}

fn mtime(path: &Path) -> i64 {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path).unwrap();
    m.mtime() * 1_000_000_000 + m.mtime_nsec()
}
