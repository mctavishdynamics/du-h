//! The name of the vault, and changes of several items at once: each is one
//! signed revision, and both recovery readers accept it.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use common::*;
use drive_client::view::Views;
use drive_client::Session;
use serde_json::{json, Value};

fn ask(s: &mut Session, op: &str, req: Value) -> Result<Value, String> {
    Views::default()
        .answer(s, op, &req)
        .map_err(|e| e.message)
        .map(|v| v.expect("a known operation"))
}

fn names(s: &mut Session, id: &str) -> Vec<String> {
    let v = ask(s, "folder", json!({ "id": id })).unwrap();
    let list = v["entries"].as_array().unwrap();
    let mut out: Vec<String> = list
        .iter()
        .map(|e| e["name"].as_str().unwrap().into())
        .collect();
    out.sort();
    out
}

#[test]
fn a_named_vault_and_grouped_changes_restore_in_both_readers() {
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, kit, _) = new_vault(&w);
    for n in ["a.txt", "b.txt", "c.txt"] {
        add_file(&mut s, n, n.as_bytes());
    }
    assert!(ask(&mut s, "vault", json!({})).unwrap()["name"].is_null());
    ask(&mut s, "nameVault", json!({"name": "Family files"})).unwrap();
    ask(&mut s, "nameVault", json!({"name": " Our files "})).unwrap();
    assert_eq!(
        ask(&mut s, "vault", json!({})).unwrap()["name"],
        "Our files"
    );
    assert!(ask(&mut s, "nameVault", json!({"name": "a/b"})).is_err());
    assert_eq!(names(&mut s, ""), ["a.txt", "b.txt", "c.txt"]);

    let id = |s: &mut Session, name: &str| {
        let v = ask(s, "folder", json!({})).unwrap();
        let list = v["entries"].as_array().unwrap().clone();
        list.iter().find(|e| e["name"] == name).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let folder = ask(&mut s, "newFolder", json!({"name": "In"})).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (a, b, c) = (
        id(&mut s, "a.txt"),
        id(&mut s, "b.txt"),
        id(&mut s, "c.txt"),
    );
    // Each group is one revision, all of it or nothing.
    let head = s.head().0;
    ask(&mut s, "moveItem", json!({"ids": [a, b], "folder": folder})).unwrap();
    assert_eq!(s.head().0, head + 1);
    assert_eq!(names(&mut s, &folder), ["a.txt", "b.txt"]);
    ask(&mut s, "trashItem", json!({"ids": [a, b, c]})).unwrap();
    assert_eq!(names(&mut s, &folder), [] as [&str; 0]);
    ask(&mut s, "untrashItem", json!({"ids": [c, a, b]})).unwrap();
    assert_eq!(s.head().0, head + 3);
    assert_eq!(names(&mut s, &folder), ["a.txt", "b.txt"]);
    let bad = json!({"ids": [c, folder], "folder": folder});
    assert!(ask(&mut s, "moveItem", bad).is_err());
    assert_eq!(s.head().0, head + 3);
    // Two of one name cannot meet in one folder.
    let far = ask(&mut s, "newFolder", json!({"name": "Far"})).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    add_file(&mut s, "A.txt", b"other");
    let upper = id(&mut s, "A.txt");
    let e = ask(
        &mut s,
        "moveItem",
        json!({"ids": [upper, a], "folder": far}),
    )
    .unwrap_err();
    assert!(e.contains("name collision"), "{e}");

    let kit_path = w.dir.path().join("kit");
    fs::write(&kit_path, kit.render(None, None)).unwrap();
    let check = |out: &Path| {
        assert_eq!(fs::read(out.join("In/a.txt")).unwrap(), b"a.txt");
        assert_eq!(fs::read(out.join("c.txt")).unwrap(), b"c.txt");
        let all = walk(out);
        assert!(!all.iter().any(|n| n.contains("Our files")), "{all:?}");
    };
    check(&restore_all(&w, &kit_path));
    let go = w.dir.path().join("drive-recover-go");
    let readers = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../readers/go");
    let Ok(built) = Command::new("go")
        .args(["build", "-o"])
        .arg(&go)
        .arg("./cmd/drive-recover-go")
        .current_dir(readers)
        .status()
    else {
        eprintln!("skipped: the Go reader, since Go is missing");
        return;
    };
    assert!(built.success());
    let out = w.dir.path().join("from-go");
    let r = Command::new(&go)
        .arg("restore")
        .arg("--key-file")
        .arg(&kit_path)
        .arg("--source")
        .arg(&w.target)
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    check(&out);
}

fn walk(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).unwrap().flatten() {
        out.push(e.path().display().to_string());
        if e.path().is_dir() {
            out.extend(walk(&e.path()));
        }
    }
    out
}
