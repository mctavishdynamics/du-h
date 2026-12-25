//! The whole window without a display, against a daemon that answers from
//! a table, as fast or as slowly as a test wants.

use std::io::{BufRead, BufReader, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use gpui::{TestAppContext, VisualTestContext};

use super::*;

type Answer = dyn Fn(&Value) -> Reply + Send + Sync;

/// A daemon in a folder of its own, and what it was asked.
pub(super) struct Fake {
    pub paths: Paths,
    pub asked: Arc<Mutex<Vec<Value>>>,
}

impl Fake {
    pub fn start(answer: impl Fn(&Value) -> Reply + Send + Sync + 'static) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let home = std::env::temp_dir().join(format!("drive-window-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
        let paths = Paths { state: home.join("state"), runtime: home.join("run") };
        std::fs::create_dir_all(&paths.state).unwrap();
        std::fs::create_dir_all(&paths.runtime).unwrap();
        std::fs::write(paths.token(), "token").unwrap();
        let listener = drive_system::link::Listener::bind(&paths.socket()).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (seen, answer): (_, Arc<Answer>) = (asked.clone(), Arc::new(answer));
        std::thread::spawn(move || {
            while let Ok(mut stream) = listener.accept() {
                let (seen, answer) = (seen.clone(), answer.clone());
                std::thread::spawn(move || {
                    let mut line = String::new();
                    BufReader::new(&mut stream).read_line(&mut line).ok();
                    let request: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    seen.lock().unwrap().push(request.clone());
                    let reply = match answer(&request) {
                        Ok(mut v) => {
                            v["ok"] = json!(true);
                            v
                        }
                        Err(e) => json!({"ok": false, "code": if e.contains("kit is protected") { json!("kitProtected") } else if e == "needs the passphrase" { json!("needsPassphrase") } else { Value::Null }, "error": e}),
                    };
                    writeln!(stream, "{reply}").ok();
                    // One that listens gets events as long as there are some.
                    while let Some(e) = (request["op"] == "subscribe").then(|| answer(&json!({"op": "next-event"})).ok()).flatten() {
                        if e["event"].is_null() || writeln!(stream, "{e}").is_err() {
                            break;
                        }
                    }
                });
            }
        });
        Self { paths, asked }
    }

    pub fn count(&self, which: impl Fn(&Value) -> bool) -> usize {
        self.asked.lock().unwrap().iter().filter(|r| which(r)).count()
    }

    pub fn open<'a>(&self, cx: &'a mut TestAppContext) -> (Entity<Drive>, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::input::bind(cx);
            keys::bind(cx);
        });
        let paths = Paths { state: self.paths.state.clone(), runtime: self.paths.runtime.clone() };
        cx.add_window_view(move |window, cx| {
            let first = read(&paths.state);
            Drive::at(paths, first, window, cx)
        })
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.paths.state.parent().unwrap());
    }
}

/// Lets time go by until `done`, or fails after ten seconds.
pub(super) fn until(what: &str, drive: &Entity<Drive>, cx: &mut VisualTestContext, mut done: impl FnMut(&Drive) -> bool) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if drive.read_with(cx, |d, _| done(d)) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
        cx.executor().advance_clock(Duration::from_millis(5));
    }
}

pub(super) fn pause(cx: &mut VisualTestContext, ms: u64) {
    for _ in 0..ms / 10 {
        std::thread::sleep(Duration::from_millis(10));
        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
    }
}

pub(super) fn file(name: &str) -> Value {
    json!({"id": name, "name": name, "kind": "file", "version": "v", "revision": 1})
}

/// A vault with two files and a folder.
/// What the daemon offers for a new vault at a service with one disk.
pub(super) fn offer() -> Value {
    json!({"choices": [
        {"id": "selfHostedOwnerS3", "title": "A bucket", "guarantee": "Yours.", "fits": false},
        {"id": "localEncryptedStore", "title": "The disk of the server", "guarantee": "One copy.", "fits": true},
    ], "suggested": "localEncryptedStore", "depends": "Recovery depends on the operator."})
}

pub(super) fn vault(r: &Value) -> Reply {
    let id = text(&r["params"], "id");
    Ok(match (text(r, "op"), text(r, "view")) {
        ("status", _) => json!({"vault": "v", "locked": false, "online": true, "head": 1}),
        ("jobs", _) => json!({"jobs": []}),
        (_, "vault") => json!({"vaultId": "0123456789", "root": "top", "name": "Files", "owner": true, "contribute": true, "recovery": "recovery-ready"}),
        (_, "folder") if id == "dir" => json!({"id": "dir", "path": [{"id": "dir", "name": "dir"}], "entries": [file("inner.txt")]}),
        (_, "folder") => json!({"id": "top", "path": [], "entries": [{"id": "dir", "name": "dir", "kind": "folder"}, file("a.txt"), file("b.txt")]}),
        (_, "folders") => json!({"folders": [{"id": "top", "name": "", "parent": null}, {"id": "dir", "name": "dir", "parent": "top"}]}),
        (_, "versions") => json!({"versions": (0..40).map(|n| json!({"version": n.to_string(), "revision": 40 - n, "at": 1, "current": n == 0})).collect::<Vec<_>>()}),
        (_, "preflight") => json!({"names": r["params"]["names"].as_array().unwrap().iter().map(|n| json!({"name": n, "state": "ok"})).collect::<Vec<_>>()}),
        _ => json!({}),
    })
}

/// Presses a control by its identifier, or by the name that a screen reader
/// says.
pub(super) fn press(name: &str, cx: &mut VisualTestContext) {
    let at = spot(name, cx).at.center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
}

pub(super) fn spots(name: &str, cx: &mut VisualTestContext) -> Vec<map::Spot> {
    cx.run_until_parked();
    let all = map::all();
    let by_id: Vec<map::Spot> = all.iter().filter(|s| s.id == name).cloned().collect();
    if by_id.is_empty() { all.into_iter().filter(|s| s.label == name).collect() } else { by_id }
}

pub(super) fn spot(name: &str, cx: &mut VisualTestContext) -> map::Spot {
    let all: Vec<String> = map::all().iter().map(|s| format!("{} ({})", s.id, s.label)).collect();
    spots(name, cx).first().cloned().unwrap_or_else(|| panic!("no {name} in {all:?}"))
}

pub(super) fn slow(what: &'static str, ms: u64) -> impl Fn(&Value) -> Reply + Send + Sync {
    move |r| {
        if text(r, "op") == what || text(r, "view") == what {
            std::thread::sleep(Duration::from_millis(ms));
        }
        vault(r)
    }
}

pub(super) fn rows(d: &Drive) -> Vec<&str> {
    d.list.rows.iter().map(|e| text(e, "name")).collect()
}

pub(super) fn opened(drive: &Entity<Drive>, cx: &mut VisualTestContext) {
    until("the files", drive, cx, |d| d.list.rows.len() == 3 && d.can_write() && !d.folders.path("dir").is_empty());
    cx.run_until_parked();
}

#[gpui::test]
fn no_key_reaches_the_files_behind_a_dialog(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    cx.simulate_keystrokes("down down");
    drive.read_with(cx, |d, _| assert_eq!(d.list.picked().iter().map(|e| text(e, "id")).collect::<Vec<_>>(), ["a.txt"]));
    let e = drive.read_with(cx, |d, _| d.list.picked()[0].clone());
    drive.update(cx, |d, cx| d.show_versions(&e, cx));
    until("the versions", &drive, cx, |d| d.dialogs.is_open());
    cx.simulate_keystrokes("delete f2 ctrl-f x");
    let inside = |cx: &mut VisualTestContext| drive.update_in(cx, |d, window, cx| d.dialog_focus.contains_focused(window, cx));
    assert!(inside(cx));
    for key in ["tab", "shift-tab"] {
        for _ in 0..20 {
            cx.simulate_keystrokes(key);
            assert!(inside(cx));
        }
    }
    // The arrows go to the oldest version.
    drive.update_in(cx, |d, window, cx| window.focus(&d.dialog_focus.clone(), cx));
    cx.simulate_keystrokes("end");
    drive.read_with(cx, |d, _| assert_eq!(d.dialogs.open().unwrap().on, 39));
    cx.simulate_keystrokes("escape");
    drive.update_in(cx, |d, window, _| {
        assert!(!d.dialogs.is_open());
        assert!(d.list_focus.is_focused(window));
        assert_eq!(rows(d), ["dir", "a.txt", "b.txt"]);
        assert_eq!(d.list.selected.len(), 1);
    });
    assert_eq!(fake.count(|r| text(r, "view") == "trashItem"), 0);
    // Back in the list the same key works again.
    cx.simulate_keystrokes("delete");
    until("the trash", &drive, cx, |_| fake.count(|r| text(r, "view") == "trashItem") == 1);
}

#[gpui::test]
fn a_finished_change_leaves_an_open_dialog_alone(cx: &mut TestAppContext) {
    let fake = Fake::start(slow("untrashItem", 100));
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    drive.update(cx, |d, cx| {
        d.change("x", Drive::view_change("untrashItem", json!({"id": "x"})), "x is back.", cx);
        d.ask_limits(cx);
    });
    cx.run_until_parked();
    cx.simulate_input("25");
    until("the change", &drive, cx, |d| d.toast() == "x is back.");
    drive.read_with(cx, |d, cx| {
        assert_eq!(d.dialogs.open().unwrap().modal, Modal::Limits);
        assert!(d.fields.send.read(cx).text().contains("25"));
    });
    cx.simulate_keystrokes("escape");
    // Neither does it end a name that is being typed.
    drive.update_in(cx, |d, window, cx| {
        d.change("x", Drive::view_change("untrashItem", json!({"id": "x"})), "x is back again.", cx);
        d.name_new(window, cx);
    });
    cx.run_until_parked();
    cx.simulate_input("Beach");
    until("the change", &drive, cx, |d| d.toast() == "x is back again.");
    drive.read_with(cx, |d, cx| assert!(d.naming.is_some() && d.fields.rename.read(cx).text() == "Beach"));
    cx.simulate_keystrokes("enter");
    until("the new folder", &drive, cx, |d| d.naming.is_none());
    until("the request", &drive, cx, |_| fake.count(|r| text(r, "view") == "newFolder" && r["params"]["name"] == "Beach") == 1);
}

#[gpui::test]
fn files_go_to_the_folder_on_screen(cx: &mut TestAppContext) {
    let fake = Fake::start(slow("folder", 150));
    let source = fake.paths.state.join("new.txt");
    std::fs::write(&source, "new").unwrap();
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    // Until the folder is there, nothing can be added to it, and its name
    // shows already.
    drive.update_in(cx, |d, window, cx| {
        d.open_folder("dir", window, cx);
        d.dropped(vec![source.clone()], cx);
        assert_eq!(d.toast(), "This folder is still being read. Try again in a moment.");
        assert!(d.list.rows.is_empty());
        assert_eq!(d.folders.path(&d.list.folder), [("dir".to_string(), "dir".to_string())]);
    });
    until("the folder", &drive, cx, |d| rows(d) == ["inner.txt"]);
    // What was dropped goes there, wherever the person goes next.
    drive.update_in(cx, |d, window, cx| {
        d.dropped(vec![source.clone()], cx);
        d.open_folder("top", window, cx);
    });
    until("the upload", &drive, cx, |_| fake.count(|r| text(r, "op") == "upload-tree") == 1);
    let asked = fake.asked.lock().unwrap();
    let r = asked.iter().find(|r| text(r, "op") == "upload-tree").unwrap();
    assert_eq!((&r["destId"], &r["collision"], &r["sources"]), (&json!("dir"), &json!("ask"), &json!([source])));
}

#[gpui::test]
fn nothing_is_added_to_search_results(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "view") {
        "search" => Ok(json!({"entries": [file("a.txt")], "coverage": {"indexed": 1, "total": 1}})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    cx.simulate_keystrokes("ctrl-f");
    // Ten keys typed fast are one search.
    cx.simulate_input("abcdefghij");
    until("the matches", &drive, cx, |d| d.list.found.is_some());
    assert!(fake.count(|r| text(r, "view") == "search") <= 2);
    drive.update(cx, |d, cx| {
        d.dropped(vec!["/etc/hostname".into()], cx);
        assert_eq!(d.toast(), "Clear the search to add files.");
    });
    pause(cx, 50);
    assert_eq!(fake.count(|r| text(r, "op") == "upload-tree"), 0);
}

#[gpui::test]
fn a_lock_leaves_nothing_and_a_late_answer_changes_nothing(cx: &mut TestAppContext) {
    let locked = Arc::new(Mutex::new(false));
    let now = locked.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "lock" => {
            *now.lock().unwrap() = true;
            Ok(json!({}))
        }
        "status" if *now.lock().unwrap() => Ok(json!({"vault": "v", "locked": true, "head": 1})),
        _ => slow("folder", 150)(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let image = Arc::new(Image::from_bytes(gpui::ImageFormat::Png, vec![1, 2, 3]));
    drive.update_in(cx, |d, window, cx| {
        for f in d.fields.all() {
            f.update(cx, |f, cx| f.set("secret", None, cx));
        }
        let job = pictures::Job { id: "p".into(), path: String::new(), role: "thumbnail" };
        d.pictures.want(job, Instant::now());
        d.pictures.next();
        d.pictures.answer("p", Some(image.clone()), Instant::now());
        let _ = image.clone().get_render_image(window, cx);
        assert!(image.is_asset_cached(cx));
        // A reading is under way when the button is pressed.
        d.load_folder(cx);
        d.lock(window, cx);
    });
    pause(cx, 400);
    drive.read_with(cx, |d, cx| {
        assert_eq!(d.phase, Phase::Locked);
        assert!(d.list.listing.is_null() && d.list.rows.is_empty() && d.vault.is_null() && d.toast().is_empty());
        for f in d.fields.all() {
            assert_eq!(f.read(cx).text(), "");
        }
        assert_eq!(d.pictures.len(), 0);
        assert!(!image.is_asset_cached(cx));
    });
}

#[gpui::test]
fn a_lock_that_failed_is_said(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| if text(r, "op") == "lock" { Err("the disk is full".into()) } else { vault(r) });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    drive.update_in(cx, |d, window, cx| d.lock(window, cx));
    drive.read_with(cx, |d, _| assert_eq!((d.phase.clone(), d.list.rows.len()), (Phase::Locked, 0)));
    until("the way back", &drive, cx, |d| d.phase == Phase::Open);
    drive.read_with(cx, |d, _| assert_eq!(d.lock_failed, "The disk is full"));
}

#[gpui::test]
fn a_restart_of_the_daemon_takes_nothing_away(cx: &mut TestAppContext) {
    // 0 answers, 1 is silent, 2 is locked.
    let state = Arc::new(AtomicU32::new(0));
    let now = state.clone();
    let fake = Fake::start(move |r| match now.load(Ordering::SeqCst) {
        1 => Err("away".into()),
        2 if text(r, "op") == "status" => Ok(json!({"vault": "v", "locked": true})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    drive.update_in(cx, |d, window, cx| d.open_folder("dir", window, cx));
    until("the folder", &drive, cx, |d| rows(d) == ["inner.txt"]);
    drive.update_in(cx, |d, window, cx| d.name_new(window, cx));
    cx.run_until_parked();
    cx.simulate_input("typed");
    state.store(1, Ordering::SeqCst);
    until("the silence", &drive, cx, |d| d.link.is_silent());
    state.store(0, Ordering::SeqCst);
    until("the answer", &drive, cx, |d| !d.link.is_silent());
    drive.read_with(cx, |d, cx| {
        assert_eq!((d.phase.clone(), rows(d), d.naming.is_some()), (Phase::Open, vec!["inner.txt"], true));
        assert_eq!(d.fields.rename.read(cx).text(), "typed");
    });
    // Locked for a moment, it comes back to the same folder.
    state.store(2, Ordering::SeqCst);
    until("the lock", &drive, cx, |d| d.phase == Phase::Locked);
    drive.read_with(cx, |d, _| assert!(d.list.rows.is_empty() && d.naming.is_none()));
    state.store(0, Ordering::SeqCst);
    until("the same folder", &drive, cx, |d| rows(d) == ["inner.txt"]);
}

#[gpui::test]
fn a_folder_opens_at_once_while_pictures_are_slow(cx: &mut TestAppContext) {
    let photo = |n: usize| json!({"id": format!("p{n}"), "name": format!("p{n:03}.jpg"), "kind": "file", "version": "v", "revision": 1, "media": "image"});
    let running = Arc::new(Mutex::new((0, 0)));
    let counted = running.clone();
    let fake = Fake::start(move |r| {
        if text(r, "op") == "preview-data" {
            let mut n = counted.lock().unwrap();
            *n = (n.0 + 1, n.1.max(n.0 + 1));
            drop(n);
            std::thread::sleep(Duration::from_secs(1));
            counted.lock().unwrap().0 -= 1;
            return Ok(json!({"state": "pending"}));
        }
        if text(r, "view") == "folder" && text(&r["params"], "id") != "dir" {
            return Ok(json!({"id": "top", "path": [], "entries": (0..500).map(photo).collect::<Vec<_>>()}));
        }
        vault(r)
    });
    let (drive, cx) = fake.open(cx);
    until("the photos", &drive, cx, |d| d.list.rows.len() == 500);
    for _ in 0..30 {
        cx.simulate_keystrokes("pagedown");
        pause(cx, 10);
    }
    let start = Instant::now();
    drive.update_in(cx, |d, window, cx| d.open_folder("dir", window, cx));
    until("the folder", &drive, cx, |d| rows(d) == ["inner.txt"]);
    let took = start.elapsed();
    assert!(took < Duration::from_millis(300), "{took:?}");
    assert!((1..=4).contains(&running.lock().unwrap().1), "{running:?}");
}

#[gpui::test]
fn a_folder_that_cannot_be_read_says_why_and_shows_later(cx: &mut TestAppContext) {
    let online = Arc::new(Mutex::new(false));
    let now = online.clone();
    let fake = Fake::start(move |r| {
        let on = *now.lock().unwrap();
        match (text(r, "op"), on) {
            ("status", false) => Ok(json!({"vault": "v", "locked": false, "online": false})),
            ("view", false) => Err("the service is not reachable; try again".into()),
            _ => vault(r),
        }
    });
    let (drive, cx) = fake.open(cx);
    until("the reason", &drive, cx, |d| !d.list.failed.is_empty());
    drive.read_with(cx, |d, _| assert!(d.phase == Phase::Open && !d.list.ready()));
    *online.lock().unwrap() = true;
    opened(&drive, cx);
}

/// A vault that keeps what is moved, renamed and trashed.
pub(super) fn living() -> impl Fn(&Value) -> Reply + Send + Sync + 'static {
    let at = |id: &str, folder: &str, kind: &str| json!({"id": id, "name": id, "kind": kind, "folder": folder, "version": "v", "revision": 1});
    let all = Mutex::new(vec![at("dir", "top", "folder"), at("in", "dir", "folder"), at("inner.txt", "dir", "file"), at("a.txt", "top", "file"), at("b.txt", "top", "file")]);
    move |r| {
        let mut all = all.lock().unwrap();
        let p = &r["params"];
        let id = if text(p, "id").is_empty() { "top" } else { text(p, "id") };
        let ids: Vec<&str> = p["ids"].as_array().map_or(vec![id], |a| a.iter().filter_map(|i| i.as_str()).collect());
        let mut set = |key: &str, v: &Value| {
            for e in all.iter_mut().filter(|e| ids.contains(&text(e, "id"))) {
                e[key] = v.clone();
            }
        };
        match text(r, "view") {
            "moveItem" => set("folder", &p["folder"]),
            "renameItem" => set("name", &p["name"]),
            "trashItem" => set("trashed", &json!(true)),
            "untrashItem" => set("trashed", &json!(false)),
            "newFolder" => {
                let mut new = at(text(p, "newId"), id, "folder");
                new["name"] = p["name"].clone();
                all.push(new);
            }
            "folder" => {
                let path = match id { "dir" => json!([{"id": "dir", "name": "dir"}]), "in" => json!([{"id": "dir", "name": "dir"}, {"id": "in", "name": "in"}]), _ => json!([]) };
                let entries: Vec<&Value> = all.iter().filter(|e| text(e, "folder") == id && e["trashed"] != true).collect();
                return Ok(json!({"id": id, "path": path, "entries": entries}));
            }
            "folders" => return Ok(json!({"folders": [{"id": "top", "name": "", "parent": null}, {"id": "dir", "name": "dir", "parent": "top"}, {"id": "in", "name": "in", "parent": "dir"}]})),
            "preflight" => {
                let of = |n: &Value| match all.iter().find(|e| text(e, "folder") == id && e["name"] == *n && e["trashed"] != true) {
                    Some(e) => json!({"name": n, "state": "identical", "existing": {"id": e["id"], "name": e["name"]}}),
                    None => json!({"name": n, "state": "ok"}),
                };
                return Ok(json!({"names": p["names"].as_array().unwrap().iter().map(of).collect::<Vec<_>>()}));
            }
            _ => return vault(r),
        }
        Ok(json!({}))
    }
}

#[gpui::test]
fn undo_puts_moved_files_back(cx: &mut TestAppContext) {
    let fake = Fake::start(living());
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    cx.simulate_keystrokes("end shift-up");
    drive.update(cx, |d, cx| d.show_move(cx));
    until("the folders", &drive, cx, |d| d.dialogs.is_open());
    cx.simulate_keystrokes("down enter");
    until("the message", &drive, cx, |d| !d.steps.is_empty());
    drive.read_with(cx, |d, _| assert_eq!(d.toast(), "Moved 2 items to dir."));
    press("undo", cx);
    let moves = || fake.asked.lock().unwrap().iter().filter(|r| text(r, "view") == "moveItem").map(|r| r["params"].clone()).collect::<Vec<_>>();
    until("the way back", &drive, cx, |_| moves().len() == 2);
    assert_eq!(moves(), [json!({"ids": ["a.txt", "b.txt"], "folder": "dir"}), json!({"ids": ["a.txt", "b.txt"], "folder": "top"})]);
}

#[gpui::test]
fn a_screen_reader_follows_the_arrows(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    cx.simulate_accessibility_activation();
    let follows = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let tree: Value = serde_json::from_str(&cx.update(|window, _| window.debug_a11y_tree_json()).unwrap()).unwrap();
        let id = tree["active_descendant_focus"].clone();
        assert!(!id.is_null(), "{tree}");
        let is = |n: &Value| (text(&n["aria"], "role").to_string(), text(&n["aria"], "label").to_string());
        let every: Vec<_> = tree["nodes"].as_object().unwrap().values().map(is).collect();
        (is(&tree["nodes"][id.as_str().unwrap()]), every)
    };
    // As the checklist for a pass with Orca in README.md has it.
    cx.simulate_keystrokes("home");
    assert_eq!(follows(cx).0, ("ListBoxOption".into(), "Folder dir".into()));
    cx.simulate_keystrokes("down");
    let ((role, label), _) = follows(cx);
    assert_eq!(role, "ListBoxOption");
    assert!(label.starts_with("Stored and committed. a.txt"), "{label}");
    cx.simulate_keystrokes("shift-down");
    let ((_, label), every) = follows(cx);
    assert!(label.contains("b.txt"), "{label}");
    assert!(every.contains(&("Button".into(), "Everything that can be done with it".into())), "{every:?}");
    assert!(every.iter().any(|x| x.1 == "2 items selected"), "{every:?}");
    // The menu, too.
    cx.simulate_keystrokes("home down shift-f10");
    let ((role, first), every) = follows(cx);
    assert_eq!((role.as_str(), first.as_str()), ("MenuItem", "Open a read-only copy"));
    assert!(every.contains(&("Menu".into(), "Actions".into())));
    cx.simulate_keystrokes("down");
    assert_eq!(follows(cx).0.1, "Preview");
}

#[gpui::test]
fn a_failure_stays_and_undo_outlives_its_message(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| if text(r, "op") == "pause" { Err("no such job".into()) } else { vault(r) });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    cx.simulate_keystrokes("end delete");
    until("the trash", &drive, cx, |d| !d.steps.is_empty());
    cx.executor().advance_clock(Duration::from_secs(60));
    until("the end of the message", &drive, cx, |d| d.toast().is_empty());
    cx.simulate_keystrokes("ctrl-z");
    until("the undo", &drive, cx, |_| fake.count(|r| text(r, "view") == "untrashItem" && r["params"]["ids"] == json!(["b.txt"])) == 1);
    cx.simulate_keystrokes("ctrl-z");
    drive.update(cx, |d, cx| d.ask(json!({"op": "pause"}), cx, |d, r, cx| d.fail(&r.unwrap_err(), cx)));
    until("the failure", &drive, cx, |d| d.toast() == "No such job");
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    drive.update(cx, |d, _| {
        assert_eq!(d.toast(), "No such job");
    });
    press("toast-close", cx);
    drive.read_with(cx, |d, _| assert!(d.toasts.is_empty()));
    assert_eq!(fake.count(|r| text(r, "view") == "untrashItem"), 1);
}

#[gpui::test]
fn back_returns_to_the_row_that_was_left(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    cx.simulate_keystrokes("home enter");
    until("the folder", &drive, cx, |d| rows(d) == ["inner.txt"]);
    drive.update(cx, |d, cx| {
        d.go(View::Trash, cx);
        // As after a click in the sidebar, the list has no keyboard now.
        d.refocus = true;
    });
    cx.simulate_keystrokes("alt-left");
    until("the folder again", &drive, cx, |d| d.view == View::Files && rows(d) == ["inner.txt"]);
    cx.simulate_keystrokes("alt-left");
    until("the first", &drive, cx, |d| rows(d).len() == 3 && d.list.selected.contains("dir"));
    cx.simulate_keystrokes("alt-right");
    until("the second", &drive, cx, |d| rows(d) == ["inner.txt"]);
}

#[gpui::test]
fn a_daemon_that_hangs_keeps_the_page_and_offers_a_restart(cx: &mut TestAppContext) {
    let hangs = Arc::new(AtomicU32::new(0));
    let now = hangs.clone();
    let fake = Fake::start(move |r| {
        if now.load(Ordering::SeqCst) == 1 && text(r, "op") == "status" {
            std::thread::sleep(Duration::from_secs(12));
        }
        vault(r)
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    hangs.store(1, Ordering::SeqCst);
    let start = Instant::now();
    while !drive.read_with(cx, |d, _| d.link.hangs()) {
        assert!(start.elapsed() < Duration::from_secs(12), "nothing says that it hangs");
        pause(cx, 100);
    }
    assert!(spot("restart-daemon", cx).label == "Restart");
    drive.read_with(cx, |d, _| assert_eq!((d.phase.clone(), rows(d).len()), (Phase::Open, 3)));
    hangs.store(0, Ordering::SeqCst);
    until("the answer", &drive, cx, |d| !d.link.is_silent());
    assert!(spots("restart-daemon", cx).is_empty());
}

// The program is a script.
#[cfg(unix)]
#[gpui::test]
fn a_daemon_that_does_not_start_says_why(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let fake = Fake::start(vault);
    std::fs::remove_file(fake.paths.socket()).unwrap();
    let program = fake.paths.state.join("drive");
    std::fs::write(&program, "#!/bin/sh\necho 'the journal is damaged' >&2\nexit 3\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (drive, cx) = fake.open(cx);
    until("the silence", &drive, cx, |d| matches!(d.phase, Phase::NoDaemon(_)));
    drive.update(cx, |d, cx| {
        d.program = program;
        d.start_daemon(false, cx);
        assert!(d.starting.is_some());
    });
    until("the reason", &drive, cx, |d| d.start_failed == "the journal is damaged");
    drive.read_with(cx, |d, _| assert!(d.starting.is_none()));
    drive.update(cx, |d, cx| {
        d.program = "/nowhere/drive".into();
        d.start_daemon(false, cx);
    });
    until("the other reason", &drive, cx, |d| d.start_failed.starts_with("/nowhere/drive: "));
}

#[gpui::test]
fn a_wrong_entry_is_said_at_its_field(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "status" => Ok(json!({"vault": null, "account": {"signedIn": true, "service": "https://drive.example"}})),
        _ => Ok(json!({})),
    });
    let (drive, cx) = fake.open(cx);
    until("the setup", &drive, cx, |d| d.phase == Phase::NoVault);
    drive.update_in(cx, |d, window, cx| {
        d.begin(Setup::Create, window, cx);
        d.fields.pass.update(cx, |f, cx| f.set("a long passphrase", None, cx));
        d.fields.again.update(cx, |f, cx| f.set("a long passphrasa", None, cx));
        d.enroll(true, window, cx);
        assert_eq!(d.fields.again.read(cx).refused(), "The two passphrases differ.");
        assert!(d.fields.again.read(cx).focus_handle_of().is_focused(window));
    });
    cx.simulate_input("x");
    // Giving up leaves no passphrase in the window.
    drive.update(cx, |d, cx| {
        assert_eq!(d.fields.again.read(cx).refused(), "");
        d.leave_setup(cx);
        assert!(d.fields.pass.read(cx).text().is_empty() && d.fields.again.read(cx).text().is_empty());
    });
}

/// The state of a computer without a vault, whose account has `vaults`.
fn fresh(vaults: u64, signed: Arc<AtomicU32>) -> impl Fn(&Value) -> Reply + Send + Sync {
    move |r| Ok(match text(r, "op") {
        "status" if signed.load(Ordering::SeqCst) == 0 => json!({"vault": null, "account": {"signedIn": false}}),
        "status" if signed.load(Ordering::SeqCst) == 2 => return vault(r),
        "status" => json!({"vault": null, "account": {"signedIn": true, "service": "https://drive.example"}}),
        "service-info" => json!({"vaults": vaults, "build": "abc"}),
        "profile" => offer(),
        "sign-in" => {
            signed.store(1, Ordering::SeqCst);
            json!({"url": "https://id.example"})
        }
        "create-vault" => {
            signed.store(2, Ordering::SeqCst);
            json!({"vault": "v", "pending": true})
        }
        _ => return vault(r),
    })
}

#[gpui::test]
fn the_sign_in_comes_first_and_enter_takes_what_fits(cx: &mut TestAppContext) {
    for (vaults, step) in [(0, Setup::Create), (1, Setup::Join)] {
        let fake = Fake::start(fresh(vaults, Arc::default()));
        let (drive, cx) = fake.open(cx);
        until("the setup", &drive, cx, |d| d.phase == Phase::NoVault);
        assert!(spots("create", cx).is_empty() && spots("join", cx).is_empty());
        // The address has the keyboard, and Enter signs in.
        cx.simulate_input("https://drive.example");
        cx.simulate_keystrokes("enter");
        until("the choice", &drive, cx, |d| d.suggested().is_some());
        assert!(spots("sign-in", cx).is_empty() && !spots("create", cx).is_empty());
        cx.simulate_keystrokes("enter");
        until("the form", &drive, cx, |d| d.setup == step);
    }
}

#[gpui::test]
fn a_new_kit_may_have_a_passphrase_and_waits_for_the_storage(cx: &mut TestAppContext) {
    let ready = Arc::new(AtomicU32::new(0));
    let now = ready.clone();
    let answer = fresh(0, Arc::new(AtomicU32::new(1)));
    let fake = Fake::start(move |r| match text(r, "op") {
        "coverage" => Ok(json!({"targets": [{"role": "primary", "covered": now.load(Ordering::SeqCst).min(1)}]})),
        "test-kit" if r["path"] == "/other.txt" => Err("this kit opens another vault".into()),
        _ => answer(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the choice", &drive, cx, |d| d.suggested() == Some(Setup::Create));
    cx.simulate_keystrokes("enter");
    // The offer makes the form longer and moves what is above it.
    until("the offer", &drive, cx, |d| d.deployment.chosen() == "localEncryptedStore");
    press("protect", cx);
    let kit = fake.paths.state.join("kit.txt");
    drive.update_in(cx, |d, window, cx| {
        for (f, words) in [(&d.fields.device, "desk"), (&d.fields.pass, "a long passphrase"), (&d.fields.again, "a long passphrase"), (&d.fields.kit_pass, "kit words"), (&d.fields.kit_again, "kit wordz")] {
            f.update(cx, |f, cx| f.set(words, None, cx));
        }
        d.enroll(true, window, cx);
        assert_eq!(d.fields.kit_again.read(cx).refused(), "The two passphrases differ.");
        d.fields.kit_again.update(cx, |f, cx| f.set("kit words", None, cx));
        d.enroll(true, window, cx);
        // Nothing is made before the owner agrees to what recovery depends on.
        assert!(d.setup_error.contains("agree"), "{}", d.setup_error);
    });
    until("the offer", &drive, cx, |d| d.deployment.chosen() == "localEncryptedStore");
    assert!(spots("profile-0", cx).is_empty());
    press("agree", cx);
    drive.update_in(cx, |d, window, cx| d.enroll(true, window, cx));
    let to = kit.clone();
    cx.simulate_new_path_selection(move |_| Some(to));
    until("the vault", &drive, cx, |d| d.runs(setup::FIRST) && d.phase == Phase::Open);
    assert!(fake.count(|r| text(r, "op") == "create-vault" && r["kitPassphrase"] == "kit words" && r["kitOut"] == json!(kit) && r["profile"] == "localEncryptedStore" && r["agree"] == true) == 1);
    drive.read_with(cx, |d, cx| assert!(d.fields.kit_pass.read(cx).text().is_empty() && !d.dialogs.is_open()));
    ready.store(1, Ordering::SeqCst);
    pause(cx, 5500);
    // The window waits without a test of its own: only the one that the
    // owner makes counts.
    until("the question", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::Prove { .. })));
    assert!(!drive.read_with(cx, |d, _| format!("{:?}", d.dialogs.open()).contains("kit words")));
    assert_eq!(fake.count(|r| text(r, "op") == "test-kit"), 0);
    // Another file says why, and the question stays.
    press("modal-ok", cx);
    cx.simulate_path_prompt_response(|_| Some(vec!["/other.txt".into()]));
    until("the refusal", &drive, cx, |d| d.dialogs.open().is_some_and(|o| o.error.contains("another vault") && !o.busy));
    press("modal-ok", cx);
    let from = kit.clone();
    cx.simulate_path_prompt_response(move |_| Some(vec![from]));
    until("the proof", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::Note { title, .. }) if title == "The vault is ready"));
    assert_eq!(fake.count(|r| text(r, "op") == "test-kit" && r["passphrase"] == "kit words" && r["path"] == json!(kit)), 1);
}

#[gpui::test]
fn a_computer_that_asks_shows_on_the_open_page(cx: &mut TestAppContext) {
    let waits = Arc::new(AtomicU32::new(0));
    let now = waits.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "pairings" if now.load(Ordering::SeqCst) == 1 => Ok(json!({"pairings": [{"request": "r", "platform": "linux"}]})),
        "pairings" => Ok(json!({"pairings": []})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    drive.update(cx, |d, cx| d.go(View::Devices, cx));
    pause(cx, 500);
    drive.read_with(cx, |d, _| assert!(d.view == View::Devices && d.pairings.is_empty()));
    waits.store(1, Ordering::SeqCst);
    // Time here goes at the pace of the test: this is five seconds.
    pause(cx, 5000);
    drive.read_with(cx, |d, _| assert_eq!(d.pairings.len(), 1));
}
