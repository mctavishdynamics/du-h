//! Local search on the device (LocalSearch, SearchView): names and paths in
//! any case and normalization, trash on request, coverage, and nothing while
//! locked. Needs DRIVE_TEST_DATABASE_URL.

mod common;

use std::fs;
use std::path::Path;

use common::*;

fn s(p: &Path) -> String {
    p.display().to_string()
}

#[test]
fn search_finds_names_and_paths_locally() {
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let token = w.dir.path().join("token");
    let pass = w.dir.path().join("passphrase");
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "search passphrase\n").unwrap();
    let d = DaemonProc::spawn(&bin, &w.dir.path().join("device"), "");
    let ok = |args: &[&str]| {
        let (code, r) = d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    };
    ok(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--kit-out",
        &s(&w.dir.path().join("kit")),
        "--label",
        "desktop",
    ]);
    ok(&["mkdir", "/Holiday 2026"]);
    ok(&["mkdir", "/Work"]);
    let files = w.dir.path().join("files");
    fs::create_dir_all(&files).unwrap();
    // "Résumé" in decomposed form (e + combining acute).
    let resume = files.join("Re\u{301}sume\u{301}.pdf");
    fs::write(&resume, b"cv").unwrap();
    let beach = files.join("beach.jpg");
    fs::write(&beach, b"not really a photo").unwrap();
    let old = files.join("old notes.txt");
    fs::write(&old, b"old").unwrap();
    ok(&["upload", &s(&resume), "/Work", "--wait"]);
    ok(&["upload", &s(&beach), "/Holiday 2026", "--wait"]);
    ok(&["upload", &s(&old), "/Work", "--wait"]);
    ok(&["trash", "/Work/old notes.txt"]);

    let paths = |r: &serde_json::Value| -> Vec<String> {
        r["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["path"].as_str().unwrap().to_string())
            .collect()
    };
    // Composed, upper-case query; decomposed stored name.
    let r = ok(&["search", "R\u{c9}SUM\u{c9}"]);
    assert_eq!(paths(&r), vec!["/Work/Re\u{301}sume\u{301}.pdf"], "{r}");
    // A folder name finds its contents too, with the folder first.
    let r = ok(&["search", "holiday"]);
    assert_eq!(
        paths(&r),
        vec!["/Holiday 2026", "/Holiday 2026/beach.jpg"],
        "{r}"
    );
    // Every term must match.
    let r = ok(&["search", "holiday", "beach"]);
    assert_eq!(paths(&r), vec!["/Holiday 2026/beach.jpg"]);
    // Trash only when asked.
    assert!(paths(&ok(&["search", "notes"])).is_empty());
    let r = ok(&["search", "notes", "--trash"]);
    assert_eq!(paths(&r), vec!["/Work/old notes.txt"]);
    assert_eq!(r["results"][0]["trashed"], true);
    assert_eq!(r["coverage"]["complete"], true, "{r}");
    assert_eq!(r["coverage"]["indexed"], 5);

    // The views of a window, over the socket.
    let paths_of = drive_daemon::paths::Paths {
        state: w.dir.path().join("device/state"),
        runtime: w.dir.path().join("device/run"),
    };
    let view = |name: &str, params: serde_json::Value| {
        drive_daemon::ipc::call(
            &paths_of,
            serde_json::json!({"op": "view", "view": name, "params": params}),
        )
    };
    let root = view("folder", serde_json::json!({})).unwrap();
    let names: Vec<&str> = root["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Holiday 2026", "Work"]);
    let holiday = &root["entries"][0]["id"];
    let inside = view("folder", serde_json::json!({"id": holiday})).unwrap();
    let photo = inside["entries"][0]["id"].as_str().unwrap();
    let facts = view("facts", serde_json::json!({"ids": [photo]})).unwrap();
    assert_eq!(facts[photo]["size"], 18);
    view(
        "renameItem",
        serde_json::json!({"id": photo, "name": "sea.jpg"}),
    )
    .unwrap();
    assert_eq!(
        view("trashList", serde_json::json!({})).unwrap()["items"][0]["name"],
        "old notes.txt"
    );
    view(
        "renameItem",
        serde_json::json!({"id": photo, "name": "beach.jpg"}),
    )
    .unwrap();

    // An upload to a folder by its identifier goes there under its present
    // name, and nowhere when the folder is gone.
    view(
        "renameItem",
        serde_json::json!({"id": holiday, "name": "Holiday"}),
    )
    .unwrap();
    let source = w.dir.path().join("dropped.txt");
    std::fs::write(&source, "dropped").unwrap();
    let drop_on = |id: &serde_json::Value| {
        drive_daemon::ipc::call(
            &paths_of,
            serde_json::json!({"op": "upload", "source": source, "destId": id}),
        )
    };
    let job = drop_on(holiday).unwrap()["job"].to_string();
    ok(&["wait", &job]);
    let inside = view("folder", serde_json::json!({"id": holiday})).unwrap();
    assert!(inside["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["name"] == "dropped.txt"));
    let gone = serde_json::json!("00000000000000000000000000000000");
    assert_eq!(
        drop_on(&gone).unwrap_err(),
        "the folder is no longer in the vault"
    );
    view(
        "renameItem",
        serde_json::json!({"id": holiday, "name": "Holiday 2026"}),
    )
    .unwrap();
    assert!(
        view("sealState", serde_json::json!({})).is_err(),
        "only views are answered"
    );

    // Locked: no search, and the index is gone from memory.
    ok(&["lock"]);
    assert!(view("folder", serde_json::json!({})).is_err());
    let (code, r) = d.cli(&["search", "beach"]);
    assert_ne!(code, 0, "{r}");
    ok(&["unlock", "--passphrase-file", &s(&pass)]);
    assert_eq!(
        paths(&ok(&["search", "beach"])),
        vec!["/Holiday 2026/beach.jpg"]
    );
}
