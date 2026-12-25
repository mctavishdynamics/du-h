//! The command line as a person and a script use it: folders, taken names,
//! versions, waits, typed passphrases, and what it says before it gives or
//! takes a device its rights. Needs DRIVE_TEST_DATABASE_URL.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{json, Value};

fn world() -> Option<World> {
    let w = World::new();
    if w.is_none() {
        skip("DRIVE_TEST_DATABASE_URL is not set");
    }
    w
}

fn jobs(desk: &Desk) -> usize {
    desk.ok(&["jobs"])["jobs"].as_array().unwrap().len()
}

fn names(desk: &Desk, path: &str) -> Vec<String> {
    let r = desk.ok(&["ls", path]);
    let mut n: Vec<String> = r["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_string())
        .collect();
    n.sort();
    n
}

/// Every folder and file below a folder, with the content of the files.
fn tree(top: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut open = vec![top.to_path_buf()];
    while let Some(dir) = open.pop() {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let name = p.strip_prefix(top).unwrap().display().to_string();
            if p.is_dir() {
                out.insert(name, None);
                open.push(p);
            } else {
                out.insert(name, Some(fs::read(p).unwrap()));
            }
        }
    }
    out
}

/// A nested folder with an empty one, and what cannot go along.
fn album(desk: &Desk) -> String {
    let top = desk.folder("album");
    for d in ["2024/may", "2024/empty"] {
        fs::create_dir_all(Path::new(&top).join(d)).unwrap();
    }
    for (name, len) in [
        ("a.bin", 10),
        ("2024/b.bin", 1_300_000),
        ("2024/may/c.bin", 0),
    ] {
        fs::write(Path::new(&top).join(name), sample(len, name)).unwrap();
    }
    top
}

#[test]
fn a_nested_folder_comes_back_the_same() {
    let Some(w) = world() else { return };
    let desk = Desk::new(&w);
    let top = album(&desk);
    let want = tree(Path::new(&top));
    std::os::unix::fs::symlink("/etc", Path::new(&top).join("link")).unwrap();
    let single = desk.file("single.txt", b"one more");
    // A link that is named itself is not followed either.
    let link = desk.dir.join("chosen link");
    std::os::unix::fs::symlink(&single, &link).unwrap();
    let r = desk.ok(&["upload", &top, &single, &link.display().to_string(), "/"]);
    assert_eq!(
        (&r["folders"], r["jobs"].as_array().unwrap().len()),
        (&json!(4), 4),
        "{r}"
    );
    let left = r["skipped"].as_array().unwrap();
    assert_eq!(left.len(), 2, "{r}");
    for name in ["album/link", "/chosen link"] {
        assert!(
            left.iter()
                .any(|x| x["path"].as_str().unwrap().ends_with(name)),
            "{name}: {r}"
        );
    }
    desk.refused(&["upload", &link.display().to_string(), "/"]);
    for j in r["jobs"].as_array().unwrap() {
        desk.wait(j.as_i64().unwrap(), "complete");
    }
    let out = restore_all(&w, &desk.dir.join("kit"));
    let find = |dir: &Path| -> std::path::PathBuf {
        let mut open = vec![dir.to_path_buf()];
        while let Some(d) = open.pop() {
            if d.file_name().is_some_and(|n| n == "album") {
                return d;
            }
            open.extend(
                fs::read_dir(d)
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .filter(|p| p.is_dir()),
            );
        }
        panic!("the folder is not restored");
    };
    let mut got = tree(&find(&out));
    got.retain(|n, _| want.contains_key(n) || !n.starts_with('.'));
    assert_eq!(got, want);

    // Again: every name is taken, and nothing is queued without a choice.
    let before = jobs(&desk);
    let why = desk.refused(&["upload", &top]);
    assert!(
        why.contains("2 more") && why.contains("--on-collision"),
        "{why}"
    );
    let r = desk.ok(&["upload", &top, "--on-collision", "skip"]);
    assert_eq!((&r["folders"], &r["jobs"]), (&json!(0), &json!([])), "{r}");
    assert_eq!(jobs(&desk), before);
}

/// What the window does: the free names go at once, and the taken ones come
/// back with both sides, each for itself.
#[test]
fn a_taken_name_holds_up_only_its_own_file() {
    let Some(w) = World::configured("", "quota_bytes = 8000000\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let desk = Desk::new(&w);
    let top = album(&desk);
    let done = |r: &Value| {
        for j in r["jobs"].as_array().unwrap() {
            desk.wait(j.as_i64().unwrap(), "complete");
        }
    };
    done(&desk.ok(&["upload", &top, "/"]));
    fs::write(Path::new(&top).join("a.bin"), b"changed since").unwrap();
    fs::write(Path::new(&top).join("2024/may/new.bin"), b"new").unwrap();
    let ask = |sources: &[&str], collision: &str, folder: Option<&Value>| {
        let mut r =
            json!({"op": "upload-tree", "sources": sources, "collision": collision, "each": true});
        match folder {
            Some(id) => r["destId"] = id.clone(),
            None => r["dest"] = "/".into(),
        }
        desk.call(r)
    };
    let r = ask(&[&top], "ask", None).unwrap();
    assert_eq!(r["jobs"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["unchanged"], 2, "{r}");
    let asked = r["asked"].as_array().unwrap();
    assert_eq!(asked.len(), 1, "{r}");
    let (one, there) = (&asked[0], &asked[0]["existing"]);
    assert_eq!((&one["same"], &one["size"]), (&json!(true), &json!(13)));
    assert_eq!(
        (&there["name"], &there["size"]),
        (&json!("a.bin"), &json!(10))
    );
    assert!(
        there["mtimeMs"].is_i64() || there["mtimeMs"].is_u64(),
        "{r}"
    );
    done(&r);
    assert_eq!(names(&desk, "/album/2024/may"), ["c.bin", "new.bin"]);

    // The answer to the question, in the folder that it named.
    let path = one["path"].as_str().unwrap();
    done(&ask(&[path], "keepBoth", Some(&one["folder"])).unwrap());
    assert_eq!(names(&desk, "/album").len(), 3);

    // What cannot fit is refused before anything is sent.
    let large = desk.file("large.bin", &sample(9_000_000, "large"));
    let before = jobs(&desk);
    let why = ask(&[&large], "ask", None).unwrap_err();
    assert!(why.contains("nothing was uploaded"), "{why}");
    assert!(why.contains("large.bin") && why.contains("free"), "{why}");
    assert_eq!(jobs(&desk), before);
}

#[test]
fn a_folder_goes_on_after_a_stop_in_the_middle() {
    let Some(w) = world() else { return };
    let mut desk = Desk::new(&w);
    let top = album(&desk);
    desk.d.restart("after-folders");
    desk.unlock();
    assert_ne!(desk.d.cli(&["upload", &top, "/"]).0, 0);
    assert_eq!(desk.d.expect_exit(), 87);
    desk.d.restart("");
    desk.unlock();
    until_ok("the three uploads", || {
        let r = desk.ok(&["jobs"]);
        let list = r["jobs"].as_array().unwrap();
        let done = list.len() == 3 && list.iter().all(|j| j["state"] == "complete");
        if done {
            Ok(())
        } else {
            Err(r)
        }
    });
    assert_eq!(names(&desk, "/"), ["album"]);
    assert_eq!(names(&desk, "/album/2024"), ["b.bin", "empty", "may"]);
    desk.d.restart("");
    desk.unlock();
    desk.d.rounds("turn", 2);
    assert_eq!(jobs(&desk), 3);
}

#[test]
fn a_folder_that_is_uploaded_again_sends_only_what_changed() {
    let Some(w) = world() else { return };
    let desk = Desk::new(&w);
    let top = desk.folder("work");
    let at = |n: usize| Path::new(&top).join(format!("{n:02}.bin"));
    for n in 0..20 {
        fs::write(at(n), sample(1_500_000, &n.to_string())).unwrap();
    }
    let done = |r: &Value| {
        for j in r["jobs"].as_array().unwrap() {
            desk.wait(j.as_i64().unwrap(), "complete");
        }
        (r["jobs"].as_array().unwrap().len(), r["unchanged"].clone())
    };
    let sent = || -> usize { query(&w, "SELECT count(*) FROM receipts").parse().unwrap() };
    // Twice in a row: what is on its way is not queued again.
    desk.ok(&["pause"]);
    desk.ok(&["limit", "--upload", "1M"]);
    let first = desk.ok(&["upload", &top, "--changed"]);
    let r = desk.ok(&["upload", &top, "--changed"]);
    assert_eq!(done(&r), (0, json!(20)), "{r}");
    desk.ok(&["limit", "--upload", "none"]);
    desk.ok(&["resume"]);
    assert_eq!(done(&first), (20, json!(0)), "{first}");
    let before = sent();

    // One changed, one only touched, one of the same size with another
    // content, and one new.
    fs::write(at(3), sample(1_600_000, "other")).unwrap();
    fs::write(at(4), fs::read(at(4)).unwrap()).unwrap();
    let r = desk.ok(&["upload", &top, "--changed"]);
    assert_eq!(done(&r), (1, json!(19)), "{r}");
    assert_eq!(sent() - before, 2);
    let count = |n: usize| {
        let r = desk.ok(&["versions", &format!("/work/{n:02}.bin")]);
        r["versions"].as_array().unwrap().len()
    };
    assert_eq!((count(3), count(4), count(5)), (2, 1, 1));
    fs::write(at(5), sample(1_500_000, "same size")).unwrap();
    fs::write(at(20), b"new").unwrap();
    let r = desk.ok(&["upload", &top, "--on-collision", "changed"]);
    assert_eq!(done(&r), (2, json!(19)), "{r}");
    assert_eq!((count(5), count(20)), (2, 1));
    // A single file follows the same rule.
    let one = at(5).display().to_string();
    let r = desk.ok(&["upload", &one, "/work", "--changed"]);
    assert_eq!(done(&r), (0, json!(1)), "{r}");
}

#[test]
fn a_taken_name_is_a_choice_and_versions_come_back() {
    let Some(w) = world() else { return };
    let desk = Desk::new(&w);
    desk.ok(&["upload", &desk.file("a.txt", b"first"), "/", "--wait"]);
    let again = desk.file("a.txt", b"the second");
    let before = jobs(&desk);
    let why = desk.refused(&["upload", &again, "/"]);
    assert!(
        why.contains("a.txt") && why.contains("--on-collision"),
        "{why}"
    );
    assert_eq!(jobs(&desk), before);
    let r = desk.ok(&["upload", &again, "/", "--on-collision", "skip"]);
    assert_eq!(r["skipped"][0]["path"], again.as_str(), "{r}");
    assert_eq!((jobs(&desk), names(&desk, "/").len()), (before, 1));
    desk.ok(&[
        "upload",
        &again,
        "/",
        "--on-collision",
        "keep-both",
        "--wait",
    ]);
    assert_eq!(names(&desk, "/"), ["a (2).txt", "a.txt"]);
    desk.ok(&["upload", &again, "/", "--on-collision", "version", "--wait"]);
    assert_eq!(names(&desk, "/").len(), 2);

    let r = desk.ok(&["versions", "/a.txt"]);
    let v = r["versions"].as_array().unwrap();
    assert_eq!(
        (v.len(), &v[0]["current"], &v[0]["size"]),
        (2, &json!(true), &json!(10))
    );
    let old = v[1]["revision"].to_string();
    let to = desk.folder("to");
    desk.ok(&["download", "/a.txt", &to, "--version", &old, "--wait"]);
    let file = desk.entries("to").remove(0);
    assert_eq!(fs::read(desk.at(&format!("to/{file}"))).unwrap(), b"first");
    desk.ok(&["restore-version", "/a.txt", &old]);
    let now = desk.folder("now");
    desk.ok(&["download", "/a.txt", &now, "--wait"]);
    assert_eq!(fs::read(desk.at("now/a.txt")).unwrap(), b"first");
    desk.ok(&["trash", "/a.txt"]);
    let r = desk.ok(&["trash-list"]);
    assert_eq!(
        (&r["items"][0]["name"], &r["items"][0]["from"]),
        (&json!("a.txt"), &json!("/"))
    );

    // All of the trash goes in one revision, and only after a yes.
    desk.ok(&["trash", "/a (2).txt"]);
    let why = desk.refused(&["empty-trash"]);
    assert!(why.contains("2 items") && why.contains("--yes"), "{why}");
    let trashed = |desk: &Desk| {
        let r = desk.ok(&["trash-list"]);
        r["items"].as_array().unwrap().len()
    };
    assert_eq!(trashed(&desk), 2);
    let head = desk.ok(&["status"])["head"].as_u64().unwrap();
    let r = desk.ok(&["empty-trash", "--yes"]);
    assert_eq!(
        (&r["purged"], &r["revision"]),
        (&json!(2), &json!(head + 1))
    );
    assert_eq!(trashed(&desk), 0);
    assert_eq!(desk.ok(&["empty-trash", "--yes"])["purged"], 0);

    // A name that comes while the file is on its way is a new question.
    desk.ok(&["limit", "--upload", "1500k"]);
    let big = desk.file("late.bin", &sample(4 << 20, "late"));
    let id = desk.ok(&["upload", &big, "/"])["job"].as_i64().unwrap();
    desk.wait(id, "transferring");
    let mut s = desk.session(&w);
    add_file(&mut s, "late.bin", b"from another device");
    desk.ok(&["limit", "--upload", "none"]);
    let j = desk.wait(id, "blocked");
    assert!(
        j["reason"].as_str().unwrap().starts_with("name collision"),
        "{j}"
    );
    assert_eq!(
        desk.ok(&["versions", "/late.bin"])["versions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    desk.ok(&["redirect", &id.to_string(), "--new-version"]);
    desk.wait(id, "complete");
    assert_eq!(
        desk.ok(&["versions", "/late.bin"])["versions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn a_wait_ends_with_a_lock_and_a_pause() {
    let Some(w) = world() else { return };
    let desk = Desk::new(&w);
    desk.ok(&["limit", "--upload", "300k"]);
    let f = desk.file("slow.bin", &sample(4 << 20, "slow"));
    let id = desk.ok(&["upload", &f, "/"])["job"].to_string();
    desk.wait(id.parse().unwrap(), "transferring");
    let waiting = |more: &[&str]| {
        Command::new(&desk.d.bin)
            .args(["wait", &id])
            .args(more)
            .env("DRIVE_HOME", &desk.d.home)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut wait = waiting(&[]);
    // It looks at the job several times.
    lasts(Duration::from_millis(500));
    assert!(wait.try_wait().unwrap().is_none());
    desk.ok(&["pause", &id]);
    assert_eq!(wait.wait().unwrap().code(), Some(7));
    let mut through = waiting(&["--through-pauses"]);
    desk.ok(&["resume", &id]);
    desk.wait(id.parse().unwrap(), "transferring");
    let mut wait = waiting(&[]);
    desk.ok(&["lock"]);
    let start = Instant::now();
    assert_eq!(wait.wait().unwrap().code(), Some(6));
    assert!(start.elapsed() < Duration::from_secs(1));
    desk.unlock();
    desk.ok(&["limit", "--upload", "none"]);
    assert_eq!(through.wait().unwrap().code(), Some(0));
}

/// Runs `drive` in a pseudo-terminal and types an answer to each question
/// that it asks. Returns the exit status and all that the screen showed.
fn typed(desk_home: &Path, bin: &Path, args: &[&str], answers: &[&str]) -> (i32, String) {
    let quoted: Vec<String> = args.iter().map(|a| format!("'{a}'")).collect();
    let line = format!("'{}' {}", bin.display(), quoted.join(" "));
    let mut child = Command::new("script")
        .args(["-qec", &line, "/dev/null"])
        .env("DRIVE_HOME", desk_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut screen = child.stdout.take().unwrap();
    let (say, heard) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = screen.read(&mut buf) {
            if n == 0 || say.send(buf[..n].to_vec()).is_err() {
                return;
            }
        }
    });
    let mut shown = String::new();
    let mut seen = 0;
    for answer in answers {
        // A question ends with a space and stays on its line.
        while !(shown.len() > seen && shown.ends_with(' ')) {
            let Ok(more) = heard.recv_timeout(Duration::from_secs(20)) else {
                panic!("no question: {shown:?}");
            };
            shown += &String::from_utf8_lossy(&more);
        }
        seen = shown.len();
        // A person reads before the answer.
        lasts(Duration::from_millis(100));
        writeln!(input, "{answer}").unwrap();
    }
    while let Ok(more) = heard.recv_timeout(Duration::from_secs(20)) {
        shown += &String::from_utf8_lossy(&more);
    }
    (child.wait().unwrap().code().unwrap(), shown)
}

#[test]
fn passphrases_are_typed_and_never_shown() {
    let Some(w) = world() else { return };
    let bin = workspace_bin("drive-daemon", "drive");
    let home = w.dir.path().join("typed");
    let mut d = DaemonProc::spawn(&bin, &home, "");
    let token = w.dir.path().join("token");
    fs::write(&token, w.idp.token("owner")).unwrap();
    let (token, kit) = (
        token.display().to_string(),
        w.dir.path().join("kit").display().to_string(),
    );
    let create = [
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &token,
        "--kit-out",
        &kit,
    ];
    let (code, shown) = typed(&home, &bin, &create, &["open sesame", "open sesamy"]);
    assert_eq!(code, 1, "{shown}");
    assert!(
        shown.contains("differ") && !shown.contains("sesam"),
        "{shown}"
    );
    assert!(d.cli(&["status"]).1["vault"].is_null());
    // It asks for a passphrase of the kit too, and says what the kit opens.
    // Before that it says what the recovery depends on, and takes no silence
    // for a consent.
    let mut answers = vec!["open sesame", "open sesame", "kit words", "kit words", "n"];
    let (code, shown) = typed(&home, &bin, &create, &answers);
    assert!(
        code != 0 && shown.contains("whoever runs this service"),
        "{shown}"
    );
    assert!(d.cli(&["status"]).1["vault"].is_null() && !Path::new(&kit).exists());
    answers[4] = "y";
    let (code, shown) = typed(&home, &bin, &create, &answers);
    assert_eq!(code, 0, "{shown}");
    assert_eq!(d.cli(&["profile"]).1["agreed"], true);
    assert!(
        shown.contains("can read every file") && shown.contains(&format!("drive test-kit {kit}")),
        "{shown}"
    );
    assert!(!shown.contains("kit words"), "{shown}");
    let (code, r) = d.cli(&["test-kit", &kit]);
    assert!(
        code != 0 && r["error"].as_str().unwrap().contains("passphrase"),
        "{r}"
    );
    let words = w.dir.path().join("words").display().to_string();
    fs::write(&words, "kit words\n").unwrap();
    let (code, r) = d.cli(&["test-kit", &kit, "--kit-passphrase-file", &words]);
    assert_eq!(code, 0, "{r}");
    d.restart("");
    assert_eq!(d.cli(&["status"]).1["locked"], true);
    let (code, shown) = typed(&home, &bin, &["unlock"], &["open sesame"]);
    assert_eq!(code, 0, "{shown}");
    assert!(!shown.contains("sesame"), "{shown}");
    assert_eq!(d.cli(&["status"]).1["locked"], false);

    // A script gives it through standard input, or gets an error.
    d.cli(&["lock"]);
    let run = |args: &[&str], text: &str| {
        let mut c = Command::new(&bin)
            .args(args)
            .env("DRIVE_HOME", &home)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let _ = c.stdin.take().unwrap().write_all(text.as_bytes());
        let out = c.wait_with_output().unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (code, said) = run(&["unlock"], "open sesame\n");
    assert!(code == Some(1) && said.contains("- to read it"), "{said}");
    assert_eq!(
        run(&["unlock", "--passphrase-file", "-"], "open sesame\n").0,
        Some(0)
    );
    let both = [
        "change-passphrase",
        "--passphrase-file",
        "-",
        "--new-passphrase-file",
        "-",
    ];
    let (code, said) = run(&both, "open sesame\nnew words\n");
    assert_eq!(code, Some(0), "{said}");
    d.cli(&["lock"]);
    assert_eq!(
        run(&["unlock", "--passphrase-file", "-"], "new words\n").0,
        Some(0)
    );

    // A person at the terminal is asked about a taken name.
    let f = w.dir.path().join("a.txt");
    fs::write(&f, "a").unwrap();
    let f = f.display().to_string();
    assert_eq!(d.cli(&["upload", &f, "--wait"]).0, 0);
    let (code, shown) = typed(&home, &bin, &["upload", &f, "--wait"], &["b"]);
    assert_eq!(code, 0, "{shown}");
    let r = d.cli(&["ls"]).1;
    assert_eq!(r["entries"].as_array().unwrap().len(), 2, "{r}");
}

#[test]
fn a_device_is_named_before_it_gets_or_loses_rights() {
    let Some(w) = world() else { return };
    let desk = Desk::new(&w);
    let laptop = DaemonProc::spawn(&desk.d.bin, &w.dir.path().join("laptop"), "");
    let (code, asked) = laptop.cli(&[
        "pair",
        "--service",
        &w.service.url,
        "--token-file",
        &desk.at("token"),
        "--passphrase-file",
        &desk.at("pass"),
        "--capabilities",
        "read,contribute,derive",
    ]);
    assert_eq!(code, 0, "{asked}");
    let request = asked["request"].as_str().unwrap();
    let approve = |more: &[&str]| {
        let mut args = vec!["approve", &request[..8], "--label", "laptop", "--code"];
        args.push(asked["fingerprint"].as_str().unwrap());
        args.extend(more);
        desk.d.cli(&args)
    };
    let (code, r) = approve(&[]);
    let why = r["error"].as_str().unwrap();
    assert!(
        code != 0 && why.contains("derive") && why.contains("--capabilities"),
        "{why}"
    );
    let list = desk.ok(&["pairings"]);
    assert_eq!(list["pairings"].as_array().unwrap().len(), 1, "{list}");
    let (code, r) = approve(&["--capabilities", "read,derive"]);
    assert_eq!(
        (code, &r["capabilities"]),
        (0, &json!("read,derive")),
        "{r}"
    );
    assert_eq!(laptop.cli(&["pair-wait", "--timeout", "30"]).0, 0);

    let state = |label: &str| {
        let r = desk.ok(&["devices"]);
        let list: Vec<Value> = r["devices"].as_array().unwrap().clone();
        let d = list.into_iter().find(|d| d["label"] == label);
        d.unwrap()["state"].as_str().unwrap().to_string()
    };
    let before = state("laptop");
    let why = desk.refused(&["revoke", "laptop"]);
    assert!(
        why.contains("laptop") && why.contains("read,derive") && why.contains("--yes"),
        "{why}"
    );
    assert_eq!(state("laptop"), before);
    assert!(desk
        .refused(&["revoke", "lapdog", "--yes"])
        .contains("lapdog"));
    desk.ok(&["revoke", "laptop", "--yes"]);
    assert_eq!(state("laptop"), "revoked");
}

#[test]
fn the_window_gets_every_view_that_the_browser_has() {
    let Some(w) = world() else { return };
    let desk = Desk::new(&w);
    let view = |op: &str, params: Value| {
        desk.call(json!({"op": "view", "view": op, "params": params}))
            .unwrap()
    };
    let root = desk.session(&w).state.root().hex();
    let made = view(
        "newFolders",
        json!({"id": root, "paths": [["One"], ["One", "In"], ["Two"]]}),
    );
    let folder = |i: usize| made["folders"][i]["id"].as_str().unwrap().to_string();
    for (name, to) in [("a.txt", "/One"), ("a.txt", "/Two"), ("b.txt", "/Two")] {
        desk.ok(&["upload", &desk.file(name, b"12345"), to, "--wait"]);
    }
    // Seventeen or more bytes for each of the three files count.
    let space = desk.ok(&["storage"]);
    assert!(
        space["usage"]["usedBytes"].as_u64().unwrap() > 50,
        "{space}"
    );
    assert!(
        space["usage"]["quotaBytes"].as_u64().unwrap() > 0,
        "{space}"
    );
    assert_eq!(space["databaseBackup"]["state"], "unknown", "{space}");
    let recent = view("recent", json!({}));
    assert_eq!(recent["entries"].as_array().unwrap().len(), 3);
    let a = recent["entries"][1].clone();
    assert_eq!(a["path"], "/Two/a.txt");
    let found = view("search", json!({"query": "txt", "under": folder(2)}));
    assert_eq!(found["total"], 2, "{found}");
    let ids = json!([a["id"]]);
    view(
        "moveItem",
        json!({"ids": ids, "folder": folder(0), "keepBoth": ids}),
    );
    let plan = view("treePlan", json!({"ids": [folder(0)]}));
    let paths: Vec<&str> = plan["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["One", "One/In", "One/a (2).txt", "One/a.txt"]);
    view("trashItem", json!({"ids": ids}));
    desk.ok(&["rename", "/One/a.txt", "a (2).txt"]);
    view("untrashItem", json!({"ids": ids, "keepBoth": true}));
    assert_eq!(names(&desk, "/One").len(), 3);
    let trash = view("trashList", json!({}));
    assert_eq!(
        (&trash["size"], trash["items"].as_array().unwrap().len()),
        (&json!(0), 0)
    );
    view("trashItem", json!({"ids": [folder(0)]}));
    assert!(view("trashList", json!({}))["items"][0]["size"].as_u64() > Some(10));
}

/// What a second device and an absent service change for the first one.
#[test]
fn the_commands_know_what_another_device_did() {
    let Some(mut w) = world() else { return };
    let desk = Desk::new(&w);
    let laptop = DaemonProc::spawn(&desk.d.bin, &w.dir.path().join("laptop"), "");
    for args in [&["ls"][..], &["upload", &desk.at("pass")]] {
        let why = laptop.cli(args).1["error"].to_string();
        assert!(why.contains("no vault on this computer"), "{why}");
    }
    let (url, token, pass) = (w.service.url.clone(), desk.at("token"), desk.at("pass"));
    let pair = [
        "pair",
        "--service",
        &url,
        "--token-file",
        &token,
        "--passphrase-file",
        &pass,
    ];
    let pairings = || {
        desk.ok(&["pairings"])["pairings"]
            .as_array()
            .unwrap()
            .clone()
    };
    let gone = |n: usize| {
        until("the other requests are gone", || pairings().len() == n);
    };
    // A second request takes the place of the first one.
    assert_eq!(laptop.cli(&pair).0, 0);
    assert_eq!(laptop.cli(&pair).0, 0);
    gone(1);
    let request = pairings()[0]["request"].as_str().unwrap().to_string();
    desk.ok(&["reject", &request[..6]]);
    let (_, asked) = laptop.cli(&pair);
    desk.ok(&[
        "approve",
        asked["request"].as_str().unwrap(),
        "--label",
        "laptop",
        "--code",
        asked["fingerprint"].as_str().unwrap(),
        "--capabilities",
        "full",
    ]);
    assert_eq!(laptop.cli(&["pair-wait", "--timeout", "30"]).0, 0);
    // Both can do everything, and the older name of the command still works.
    assert!(desk.refused(&["full-access"]).contains("already"));
    let (code, r) = laptop.cli(&["become-owner"]);
    assert!(
        code != 0 && r["error"].as_str().unwrap().contains("already"),
        "{r}"
    );

    // The other device adds a file; this one finds it without a look first.
    let f = desk.file("note.txt", b"one");
    assert_eq!(laptop.cli(&["mkdir", "/Trip"]).0, 0);
    assert_eq!(laptop.cli(&["upload", &f, "/Trip", "--wait"]).0, 0);
    let at = "/Trip/note.txt";
    let list = desk.ok(&["versions", at])["versions"].clone();
    let first = list[0]["revision"].as_u64().unwrap();
    assert_eq!(names(&desk, at), ["note.txt"]);
    assert!(desk.refused(&["versions", "/Trip"]).contains("a folder"));
    assert!(desk.refused(&["upload", &f, "/Nowhere"]).contains("not in"));
    assert_eq!(jobs(&desk), 0);

    // The current version is not deleted from under the file.
    fs::write(&f, b"two").unwrap();
    let up = ["upload", &f, "/Trip", "--on-collision", "version", "--wait"];
    desk.ok(&up);
    let list = desk.ok(&["versions", at])["versions"].clone();
    let current = list[0]["revision"].as_u64().unwrap();
    assert_ne!(current, first);
    let purge = |r: u64| {
        [
            "purge".into(),
            at.into(),
            "--version".into(),
            r.to_string(),
            "--yes".into(),
        ]
    };
    let (now, before): ([String; 5], [String; 5]) = (purge(current), purge(first));
    let why = desk.refused(&now.each_ref().map(|s| s.as_str()));
    assert!(why.contains("is the current version"), "{why}");
    desk.ok(&["restore-version", at, &first.to_string()]);
    let why = desk.refused(&before.each_ref().map(|s| s.as_str()));
    assert!(why.contains("is the current version"), "{why}");
    desk.ok(&now.each_ref().map(|s| s.as_str()));

    // A removed device says so.
    desk.ok(&["revoke", "laptop", "--yes"]);
    assert_ne!(laptop.cli(&["ls"]).0, 0);
    assert_eq!(laptop.cli(&["status"]).1["denied"], true);
    assert_eq!(laptop.cli(&["status"]).1["removed"], true);
    assert_eq!(desk.ok(&["status"])["denied"], false);

    // Without the service the list is the last one, and says that it is.
    assert_eq!(desk.ok(&["ls", "/"])["away"], false);
    w.service.stop();
    let r = desk.ok(&["ls", "/"]);
    assert_eq!(
        (&r["away"], &r["entries"][0]["name"]),
        (&json!(true), &json!("Trip"))
    );
}
