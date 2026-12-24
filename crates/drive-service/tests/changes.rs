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

    both_readers(&w, &kit, |out| {
        assert_eq!(fs::read(out.join("In/a.txt")).unwrap(), b"a.txt");
        assert_eq!(fs::read(out.join("c.txt")).unwrap(), b"c.txt");
        let all = walk(out);
        assert!(!all.iter().any(|n| n.contains("Our files")), "{all:?}");
    });
}

/// Restores the vault with the Rust and the Go reader.
fn both_readers(w: &World, kit: &drive_archive::kit::Kit, check: impl Fn(&Path)) {
    let kit_path = w.dir.path().join("kit");
    fs::write(&kit_path, kit.render(None, None)).unwrap();
    check(&restore_all(w, &kit_path));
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

fn id_of(s: &mut Session, folder: &str, name: &str) -> String {
    let v = ask(s, "folder", json!({ "id": folder })).unwrap();
    let list = v["entries"].as_array().unwrap();
    let e = list.iter().find(|e| e["name"] == name);
    e.unwrap_or_else(|| panic!("{name}: {v}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn folder(s: &mut Session, parent: &str, name: &str) -> String {
    ask(s, "newFolder", json!({"id": parent, "name": name})).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn code(e: &str) -> Option<&'static str> {
    drive_client::view::error_code(e)
}

#[test]
fn a_restore_from_trash_never_moves_or_renames_silently() {
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, kit, _) = new_vault(&w);
    let (home, other) = (folder(&mut s, "", "Home"), folder(&mut s, "", "Other"));
    let inner = folder(&mut s, &home, "Inner");
    add_file(&mut s, "a.txt", b"first");
    let a = id_of(&mut s, "", "a.txt");
    ask(&mut s, "moveItem", json!({"id": a, "folder": inner})).unwrap();
    ask(&mut s, "trashItem", json!({"id": a})).unwrap();
    ask(&mut s, "trashItem", json!({"id": home})).unwrap();

    // The original folder is in the trash, below another trashed folder.
    let head = s.head().0;
    let e = ask(&mut s, "untrashItem", json!({"id": a})).unwrap_err();
    assert_eq!(code(&e), Some("folderGone"), "{e}");
    let e = ask(&mut s, "untrashItem", json!({"id": a, "keepBoth": true})).unwrap_err();
    assert_eq!(code(&e), Some("folderGone"), "{e}");
    // A destination must be a live folder, and not the item itself.
    for to in [&home, &inner, &a] {
        let e = ask(&mut s, "untrashItem", json!({"id": a, "folder": to})).unwrap_err();
        assert_eq!(code(&e), None, "{e}");
    }
    assert_eq!(s.head().0, head, "nothing was signed");
    // Together with the folder above it, it goes home.
    ask(&mut s, "untrashItem", json!({"ids": [a, home]})).unwrap();
    assert_eq!(names(&mut s, &inner), ["a.txt"]);

    // The name is taken: a choice, then a numbered name.
    ask(&mut s, "trashItem", json!({"id": a})).unwrap();
    add_file(&mut s, "a.txt", b"second");
    let b = id_of(&mut s, "", "a.txt");
    ask(&mut s, "moveItem", json!({"id": b, "folder": inner})).unwrap();
    let e = ask(&mut s, "untrashItem", json!({"id": a})).unwrap_err();
    assert_eq!(code(&e), Some("nameCollision"), "{e}");
    let head = s.head().0;
    ask(&mut s, "untrashItem", json!({"id": a, "keepBoth": true})).unwrap();
    assert_eq!(s.head().0, head + 1, "one signed revision");
    assert_eq!(names(&mut s, &inner), ["a (2).txt", "a.txt"]);

    // Two of one name into one folder; a name that only looks alike stays.
    add_file(&mut s, "A.TXT", b"third");
    let c = id_of(&mut s, "", "A.TXT");
    ask(&mut s, "trashItem", json!({"ids": [a, b, c]})).unwrap();
    ask(&mut s, "renameItem", json!({"id": a, "name": "a.txt"})).unwrap();
    let all = json!({"ids": [a, b, c], "folder": other});
    let e = ask(&mut s, "untrashItem", all.clone()).unwrap_err();
    assert_eq!(code(&e), Some("nameCollision"), "{e}");
    let mut both = all;
    both["keepBoth"] = json!(true);
    ask(&mut s, "untrashItem", both).unwrap();
    assert_eq!(names(&mut s, &other), ["A.TXT", "a (2).txt", "a.txt"]);

    both_readers(&w, &kit, |out| {
        assert_eq!(fs::read(out.join("Other/a.txt")).unwrap(), b"first");
        assert_eq!(fs::read(out.join("Other/a (2).txt")).unwrap(), b"second");
        assert_eq!(fs::read(out.join("Other/A.TXT")).unwrap(), b"third");
        assert!(out.join("Home/Inner").is_dir());
    });
}

#[test]
fn a_change_that_a_reader_would_skip_is_never_signed() {
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _, _) = new_vault(&w);
    let root = s.state.root().hex();
    let (top, gone) = (folder(&mut s, "", "Top"), folder(&mut s, "", "Gone"));
    let below = folder(&mut s, &top, "Below");
    add_file(&mut s, "f.txt", b"f");
    let f = id_of(&mut s, "", "f.txt");
    ask(&mut s, "trashItem", json!({"id": gone})).unwrap();
    let head = s.head().0;
    for (op, req) in [
        ("newFolder", json!({"id": f, "name": "x"})),
        ("newFolder", json!({"id": gone, "name": "x"})),
        ("newFolder", json!({"id": "0".repeat(32), "name": "x"})),
        ("moveItem", json!({"id": top, "folder": f})),
        ("moveItem", json!({"id": f, "folder": gone})),
        ("moveItem", json!({"id": top, "folder": top})),
        ("moveItem", json!({"id": top, "folder": below})),
        ("moveItem", json!({"id": root, "folder": top})),
        ("renameItem", json!({"id": root, "name": "x"})),
        ("renameItem", json!({"name": "x"})),
        ("trashItem", json!({"id": root})),
        ("trashItem", json!({"ids": [f, root]})),
        ("purgeItem", json!({"id": root})),
        ("untrashItem", json!({"id": gone, "folder": f})),
        ("untrashItem", json!({"id": f, "folder": top})),
    ] {
        assert!(ask(&mut s, op, req.clone()).is_err(), "{op} {req}");
    }
    assert_eq!(s.head().0, head, "nothing was signed");
    // The purge says which versions went, those below a folder too.
    ask(&mut s, "moveItem", json!({"id": f, "folder": below})).unwrap();
    let r = ask(&mut s, "purgeItem", json!({"id": top})).unwrap();
    assert_eq!(r["purged"].as_array().unwrap().len(), 1, "{r}");
}

#[test]
fn two_names_of_one_source_folder_may_fold_alike() {
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _, _) = new_vault(&w);
    let mut states = |req: Value| -> Vec<String> {
        let v = ask(&mut s, "preflight", req).unwrap();
        let list = v["names"].as_array().unwrap();
        list.iter()
            .map(|n| n["state"].as_str().unwrap().into())
            .collect()
    };
    let pair = json!(["file.txt", "FILE.txt"]);
    assert_eq!(states(json!({ "names": pair })), ["ok", "ok"]);
    assert_eq!(
        states(json!({"names": ["file.txt", "file.txt"]})),
        ["ok", "duplicate"]
    );
    // From two source folders it is a collision of the selection.
    assert_eq!(
        states(json!({"names": pair, "sources": ["/a", "/b"]})),
        ["ok", "duplicate"]
    );
    assert_eq!(
        states(json!({"names": pair, "sources": ["/a", "/a"]})),
        ["ok", "ok"]
    );
    // A folder of such a pair is made only with what preflight allowed.
    folder(&mut s, "", "Pics");
    assert!(ask(&mut s, "newFolder", json!({"name": "PICS"})).is_err());
    let odd = json!({"name": "PICS", "alike": ["Other"]});
    assert!(ask(&mut s, "newFolder", odd).is_err());
    ask(
        &mut s,
        "newFolder",
        json!({"name": "PICS", "alike": ["Pics"]}),
    )
    .unwrap();
    let v = ask(&mut s, "folder", json!({})).unwrap();
    assert!(v["entries"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["similar"] == true));
}
