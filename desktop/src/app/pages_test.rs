//! The pages and dialogs, by the names of their controls.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use gpui::{Modifiers, TestAppContext, VisualTestContext, size};

use super::tests::{Fake, file, offer, opened, pause, press, rows, spot, spots, until, vault};
use super::*;

fn asks(fake: &Fake, op: &str) -> Vec<Value> {
    fake.asked.lock().unwrap().iter().filter(|r| text(r, "op") == op).cloned().collect()
}

fn clipboard(cx: &VisualTestContext) -> String {
    cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default()
}

fn says(d: &Drive, what: &str) -> bool {
    d.toast().contains(what)
}

fn error(d: &Drive) -> &str {
    d.dialogs.open().map_or("", |o| o.error.as_str())
}

#[gpui::test]
fn a_small_window_keeps_the_names(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    cx.simulate_resize(size(px(1180.), px(760.)));
    opened(&drive, cx);
    assert!(!spots("nav-settings", cx).is_empty() && !spots("by-time", cx).is_empty());
    // A name keeps its room at every width: the time gives way, and below
    // 760 the columns do.
    press("row-1", cx);
    for width in [1180., 1060., 900., 760., 759., 560.] {
        cx.simulate_resize(size(px(width), px(760.)));
        cx.run_until_parked();
        assert!(!spots("panel-name", cx).is_empty(), "{width}");
        if width >= 760. {
            assert!(spot("row-1", cx).at.size.width >= px(260.), "{width}");
        }
    }
    cx.simulate_resize(size(px(560.), px(400.)));
    cx.run_until_parked();
    // The file covers the one column.
    assert!(spots("row-1", cx).is_empty());
    press("close-panel", cx);
    // The list has the whole width, and what the name needs goes to it.
    assert!(spots("nav-devices", cx).is_empty());
    assert!(spot("row-1", cx).at.size.width >= px(540.), "{:?}", spot("row-1", cx).at);
    assert!(!spots("by-time", cx).is_empty() && !spots("by-size", cx).is_empty());
    // With a larger text a name keeps its room, and the time leaves.
    drive.update(cx, |d, cx| {
        d.zoom = 150;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(spots("by-time", cx).is_empty() && !spots("by-size", cx).is_empty());
    drive.update(cx, |d, cx| {
        d.zoom = 100;
        cx.notify();
    });
    cx.run_until_parked();
    // What has no tab is in the menu of the last one, and Escape closes it.
    press("nav-more", cx);
    press("Settings", cx);
    press("nav-devices", cx);
    drive.read_with(cx, |d, _| assert!(d.view == View::Devices && d.menu.is_none()));
    press("nav-more", cx);
    cx.simulate_click(gpui::point(px(100.), px(200.)), Modifiers::default());
    cx.run_until_parked();
    drive.read_with(cx, |d, _| assert!(d.menu.is_none()));
    press("nav-more", cx);
    cx.simulate_keystrokes("escape");
    drive.read_with(cx, |d, _| assert!(d.menu.is_none() && d.view == View::Devices));
}

#[gpui::test]
fn an_idle_window_draws_nothing(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    pause(cx, 1500);
    let before = drive.read_with(cx, |d, _| d.frames);
    let asked = asks(&fake, "status").len();
    // The clock of the window goes by 35 seconds.
    for _ in 0..70 {
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(asks(&fake, "status").len() > asked + 3, "it still asks");
    assert_eq!(drive.read_with(cx, |d, _| d.frames), before);
}

#[gpui::test]
fn an_event_of_the_daemon_is_shown_before_the_next_question(cx: &mut TestAppContext) {
    let (tell, told) = std::sync::mpsc::channel::<()>();
    let told = std::sync::Mutex::new(told);
    let fake = Fake::start(move |r| match text(r, "op") {
        "subscribe" => Ok(json!({"events": true})),
        "next-event" => match told.lock().unwrap().recv() {
            Ok(()) => Ok(json!({"event": "state", "state": {}})),
            Err(_) => Err("the end".into()),
        },
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    pause(cx, 300);
    // The clock of the window stands still, so no interval ends.
    let asked = asks(&fake, "status").len();
    std::thread::sleep(Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(asks(&fake, "status").len(), asked);
    tell.send(()).unwrap();
    let start = Instant::now();
    while asks(&fake, "status").len() == asked {
        assert!(start.elapsed() < Duration::from_secs(5), "the event changed nothing");
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
}

#[gpui::test]
fn a_slow_check_holds_up_nothing_else(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "access-check" => {
            std::thread::sleep(Duration::from_secs(2));
            Ok(json!({"checks": []}))
        }
        "coverage" => {
            std::thread::sleep(Duration::from_secs(2));
            Ok(json!({}))
        }
        "access-list" => Ok(json!({"paths": [{"name": "a", "source": "/copy", "lastCheck": null}]})),
        "gc-plan" if r["preview"] == true => Ok(json!({"preview": true, "expiring": [{"path": "/old.txt", "bytes": 5}], "objects": 1, "bytes": 5})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-storage", cx);
    until("the read path", &drive, cx, |d| !d.access.is_empty());
    press("check", cx);
    drive.read_with(cx, |d, _| assert!(d.runs("access")));
    // Another action of the same page works, and a folder opens at once.
    press("plan", cx);
    until("the plan", &drive, cx, |d| d.dialogs.is_open());
    // So far only the list of what would go was asked for.
    let plans = || asks(&fake, "gc-plan").iter().map(|r| r["preview"] == true).collect::<Vec<_>>();
    assert_eq!(plans(), [true]);
    press("modal-ok", cx);
    until("the cleanup", &drive, cx, |d| !d.dialogs.is_open());
    assert_eq!(plans(), [true, false]);
    press("root", cx);
    let start = Instant::now();
    press("row-0", cx);
    // Its name stands in the path before anything answered.
    assert_eq!(spot("crumb-1", cx).label, "dir");
    until("the folder", &drive, cx, |d| rows(d) == ["inner.txt"]);
    assert!(start.elapsed() < Duration::from_millis(400), "{:?}", start.elapsed());
    cx.simulate_keystrokes("ctrl-shift-n");
    cx.simulate_input("New");
    cx.simulate_keystrokes("enter");
    until("the new folder", &drive, cx, |_| fake.count(|r| text(r, "view") == "newFolder") == 1);
    drive.read_with(cx, |d, _| assert!(d.runs("access"), "the check still runs"));
}

#[gpui::test]
fn a_protected_kit_asks_for_its_passphrase(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match (text(r, "op"), text(r, "passphrase")) {
        ("test-kit" | "refresh-kit", "") => Err("the kit is protected; give its passphrase".into()),
        ("test-kit" | "refresh-kit", "of the kit") => Ok(json!({})),
        ("test-kit" | "refresh-kit", _) => Err("the passphrase does not open this file".into()),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    for (button, op, done) in [("test-kit", "test-kit", "The kit opens this vault"), ("renew-kit", "refresh-kit", "The new kit is at")] {
        press("nav-settings", cx);
        press(button, cx);
        cx.simulate_path_prompt_response(|_| Some(vec!["/tmp/kit.txt".into()]));
        until("the question", &drive, cx, |d| d.dialogs.is_open());
        // The field has the keyboard; a wrong entry is said and asked again.
        cx.simulate_input("wrong");
        cx.simulate_keystrokes("enter");
        until("the refusal", &drive, cx, |d| error(d).contains("does not open"));
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input("of the kit");
        cx.simulate_keystrokes("enter");
        until("the proof", &drive, cx, |d| !d.dialogs.is_open() && says(d, done));
        assert_eq!(asks(&fake, op).len(), 3);
        // Nothing of it stays in the window.
        drive.read_with(cx, |d, cx| assert_eq!(d.fields.kit.read(cx).text(), ""));
    }
    assert_eq!(asks(&fake, "refresh-kit")[2]["out"], "/tmp/kit-renewed.txt");
}

#[gpui::test]
fn the_passphrase_changes_from_the_settings(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "change-passphrase" if text(r, "passphrase") != "the present one" => Err("the unlock passphrase does not open the keystore".into()),
        "change-passphrase" => Ok(json!({"keyringProblem": null})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-settings", cx);
    press("passphrase", cx);
    // Enter goes on to the next field, and from the last one changes it.
    for words in ["not this one", "a new passphrase", "a new passphrasa"] {
        cx.simulate_input(words);
        cx.simulate_keystrokes("enter");
    }
    drive.read_with(cx, |d, cx| assert_eq!(d.fields.repeat.read(cx).refused(), "The two passphrases differ."));
    cx.simulate_keystrokes("backspace e enter");
    until("the refusal", &drive, cx, |d| d.dialogs.open().is_some_and(|o| !o.busy) && asks(&fake, "change-passphrase").len() == 1);
    drive.read_with(cx, |d, cx| assert_eq!(d.fields.present.read(cx).refused(), "This is not the present passphrase."));
    drive.update(cx, |d, cx| d.fields.present.update(cx, |f, cx| f.set("the present one", None, cx)));
    press("modal-ok", cx);
    until("the change", &drive, cx, |d| !d.dialogs.is_open() && says(d, "new passphrase unlocks"));
    drive.read_with(cx, |d, cx| assert!(d.fields.secrets().iter().all(|f| f.read(cx).text().is_empty())));
}

#[gpui::test]
fn a_forgotten_passphrase_has_a_way_on(cx: &mut TestAppContext) {
    let aside = Arc::new(AtomicU32::new(0));
    let now = aside.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "status" if now.load(Ordering::SeqCst) == 1 => Ok(json!({"vault": null, "kept": [{"id": "k", "vault": "0123456789", "service": "https://drive.example", "at": 1}]})),
        "status" => Ok(json!({"vault": "v", "locked": true})),
        "switch-vault" => {
            now.store(1, Ordering::SeqCst);
            Ok(json!({}))
        }
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the card", &drive, cx, |d| d.phase == Phase::Locked);
    press("forgot", cx);
    press("modal-ok", cx);
    until("the setup", &drive, cx, |d| d.phase == Phase::NoVault && d.setup == Setup::Join);
    assert_eq!(spot("kept-0", cx).label, "Go back to it");
    press("kept-0", cx);
    until("the way back", &drive, cx, |_| asks(&fake, "switch-vault").len() == 2);
    assert_eq!(asks(&fake, "switch-vault").iter().map(|r| r["to"].clone()).collect::<Vec<_>>(), [Value::Null, json!("k")]);
}

/// A daemon whose jobs a test sets.
fn with_jobs(jobs: Arc<std::sync::Mutex<Vec<Value>>>) -> impl Fn(&Value) -> Reply + Send + Sync {
    move |r| match text(r, "op") {
        "jobs" => Ok(json!({"jobs": jobs.lock().unwrap().clone()})),
        "open" => Ok(json!({"job": 7, "file": "/run/opened/a.txt"})),
        "download" => Ok(json!({"job": if r["path"] == "/a.txt" { 1 } else { 2 }})),
        "forget-jobs" => {
            jobs.lock().unwrap().retain(|j| if r["job"].is_null() { text(j, "state") == "paused" } else { r["job"] != j["job"] });
            Ok(json!({}))
        }
        _ => vault(r),
    }
}

fn job(id: u64, name: &str, direction: &str, state: &str) -> Value {
    json!({"job": id, "name": name, "direction": direction, "state": state, "dest": if direction == "upload" { "/" } else { "/home/me/Down loads" }, "size": 10, "confirmedBytes": 5, "reason": "", "priority": 0})
}

#[gpui::test]
fn a_file_opens_as_a_read_only_copy(cx: &mut TestAppContext) {
    let jobs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fake = Fake::start(with_jobs(jobs.clone()));
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let at = spot("row-1", cx).at.center();
    cx.simulate_event(gpui::MouseDownEvent { position: at, modifiers: Modifiers::default(), button: gpui::MouseButton::Left, click_count: 2, first_mouse: false });
    cx.simulate_event(gpui::MouseUpEvent { position: at, modifiers: Modifiers::default(), button: gpui::MouseButton::Left, click_count: 2 });
    until("the request", &drive, cx, |d| d.batches.len() == 1);
    assert_eq!(asks(&fake, "open")[0]["id"], "a.txt");
    assert_eq!(cx.opened_path(), None, "not before every byte is there");
    let mut done = job(7, "a.txt", "download", "complete");
    done["file"] = json!("/run/opened/a.txt");
    jobs.lock().unwrap().push(done);
    until("the end", &drive, cx, |d| d.batches.is_empty());
    assert_eq!(cx.opened_path(), Some("/run/opened/a.txt".into()));
}

#[gpui::test]
fn quick_presses_on_an_item_that_was_replaced_select_the_new_one(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let at = spot("row-1", cx).at.center();
    let press = |count: usize, cx: &mut VisualTestContext| {
        cx.simulate_event(gpui::MouseDownEvent { position: at, modifiers: Modifiers::default(), button: gpui::MouseButton::Left, click_count: count, first_mouse: false });
        cx.simulate_event(gpui::MouseUpEvent { position: at, modifiers: Modifiers::default(), button: gpui::MouseButton::Left, click_count: count });
    };
    // As when an upload ended under the pointer: its row was another one.
    drive.update(cx, |d, _| d.clicked = "job-1".into());
    press(2, cx);
    drive.read_with(cx, |d, _| assert!(d.list.selected.is_empty(), "the second press was meant for the former one"));
    press(3, cx);
    drive.read_with(cx, |d, _| assert!(d.list.selected.contains("a.txt")));
    assert!(asks(&fake, "open").is_empty());
}

#[gpui::test]
fn the_end_of_a_download_leads_to_the_files(cx: &mut TestAppContext) {
    let jobs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fake = Fake::start(with_jobs(jobs.clone()));
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("row-1", cx);
    cx.simulate_keystrokes("shift-down");
    drive.update(cx, |d, cx| d.download(cx));
    cx.simulate_path_prompt_response(|_| Some(vec!["/home/me/Down loads".into()]));
    until("the start", &drive, cx, |d| !d.batches.is_empty() && asks(&fake, "download").len() == 2);
    jobs.lock().unwrap().push(job(1, "a.txt", "download", "complete"));
    pause(cx, 1200);
    drive.read_with(cx, |d, _| assert!(!says(d, "files are in")));
    jobs.lock().unwrap().push(job(2, "b.txt", "download", "complete"));
    until("the notice", &drive, cx, |d| d.toast() == "2 files are in Down loads.");
    // Without a file manager that can select, the folder opens.
    press("toast-show", cx);
    until("the folder", &drive, cx, |_| true);
    pause(cx, 100);
    assert_eq!(cx.opened_path(), Some("/home/me/Down loads".into()));
    press("nav-transfers", cx);
    assert_eq!(spot("show-1", cx).label, "Show a.txt in its folder");
}

#[gpui::test]
fn ended_transfers_go_off_the_list(cx: &mut TestAppContext) {
    let jobs = Arc::new(std::sync::Mutex::new(vec![job(1, "one", "upload", "failed"), job(2, "two", "upload", "complete"), job(3, "three", "upload", "paused")]));
    let fake = Fake::start(with_jobs(jobs.clone()));
    let (drive, cx) = fake.open(cx);
    opened_with(&drive, cx);
    assert_eq!(spot("nav-transfers", cx).label, "Transfers, 1 needs you");
    press("nav-transfers", cx);
    press("restart-1", cx);
    until("the new start", &drive, cx, |_| asks(&fake, "restart").len() == 1);
    press("forget-2", cx);
    until("one less", &drive, cx, |d| d.jobs.len() == 2);
    // The fields of the limits are in their dialog and nowhere else.
    assert!(spots("Most to send, in MB per second", cx).is_empty());
    press("limits", cx);
    assert!(!spots("Most to send, in MB per second", cx).is_empty());
    drive.update_in(cx, |d, _, cx| d.fields.parts.update(cx, |f, cx| f.set("2", None, cx)));
    cx.simulate_input("2,5");
    cx.simulate_keystrokes("enter");
    until("the limits", &drive, cx, |d| !d.dialogs.is_open());
    assert_eq!(asks(&fake, "limits")[0]["upload"], 2_500_000);
    assert_eq!(asks(&fake, "limits")[0]["workers"], 2);
    press("clear-finished", cx);
    until("the count", &drive, cx, |d| d.jobs.len() == 1);
    assert_eq!(spot("nav-transfers", cx).label, "Transfers, 1 active");
    assert!(spots("clear-finished", cx).is_empty());
}

#[gpui::test]
fn the_marks_of_a_transfer_follow_its_version(cx: &mut TestAppContext) {
    let mut one = job(1, "one", "upload", "waitingForNetwork");
    one["version"] = json!("v1");
    one["publishing"] = json!(true);
    let mut two = job(2, "two", "upload", "complete");
    two["version"] = json!("v2");
    let list = vec![one.clone(), two, job(3, "three", "upload", "transferring"), job(4, "four", "download", "complete"), job(5, "five", "upload", "failed")];
    let jobs = Arc::new(std::sync::Mutex::new(list));
    let answer = with_jobs(jobs.clone());
    let kept = Arc::new(std::sync::Mutex::new(vec!["v2"]));
    let now = kept.clone();
    let fake = Fake::start(move |r| match text(r, "view") {
        "holds" => {
            let asked = r["params"]["versions"].as_array().unwrap().clone();
            let there = now.lock().unwrap().clone();
            Ok(json!({"holds": asked.iter().filter(|v| there.contains(&v.as_str().unwrap())).map(|v| json!({"version": v, "revision": 1, "name": "x", "media": null, "checked": {"ok": true, "at": 1}})).collect::<Vec<_>>()}))
        }
        _ => answer(r),
    });
    let (drive, cx) = fake.open(cx);
    opened_with(&drive, cx);
    press("nav-transfers", cx);
    until("the marks", &drive, cx, |d| d.held.len() == 1);
    // Saving its record, also while it waits: nothing is confirmed yet.
    assert!(spot("marks-1", cx).label.starts_with("Stored: pending, Catalog committed: pending, Independently recoverable: no"));
    let done = spot("marks-2", cx).label;
    assert!(done.starts_with("Stored: yes, Catalog committed: yes") && done.contains("Verified: yes"), "{done}");
    for other in ["marks-3", "marks-4", "marks-5"] {
        assert!(spots(other, cx).is_empty(), "{other}");
    }
    // The first one ends, and the vault has it. The other was deleted.
    *kept.lock().unwrap() = vec!["v1"];
    one["state"] = json!("complete");
    one["publishing"] = json!(false);
    jobs.lock().unwrap()[0] = one;
    until("the new marks", &drive, cx, |d| d.held.contains_key("v1") && d.held.len() == 1);
    assert!(spot("marks-1", cx).label.starts_with("Stored: yes"));
    assert!(spots("marks-2", cx).is_empty());
}

fn opened_with(drive: &Entity<Drive>, cx: &mut VisualTestContext) {
    until("the files", drive, cx, |d| d.list.rows.len() >= 3 && d.can_write() && !d.jobs.is_empty());
}

#[gpui::test]
fn many_transfers_build_only_the_rows_in_view(cx: &mut TestAppContext) {
    let jobs = Arc::new(std::sync::Mutex::new((0..5000).map(|n| job(n, &format!("f{n}"), "upload", "complete")).collect::<Vec<_>>()));
    let fake = Fake::start(with_jobs(jobs));
    let (drive, cx) = fake.open(cx);
    opened_with(&drive, cx);
    press("nav-transfers", cx);
    let shown = map::all().iter().filter(|s| s.id.starts_with("forget-")).count();
    assert!((5..80).contains(&shown), "{shown}");
    let before = spot("h-Finished", cx).at;
    cx.simulate_event(gpui::ScrollEvent { position: gpui::point(px(600.), px(400.)), delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-90000.))), ..Default::default() });
    cx.run_until_parked();
    assert!(spots("h-Finished", cx).is_empty(), "{before:?}");
    assert!(map::all().iter().any(|s| s.id.starts_with("forget-")));
}

#[gpui::test]
fn what_is_uploaded_here_shows_in_the_folder(cx: &mut TestAppContext) {
    let mut other = job(2, "elsewhere", "upload", "queued");
    other["dest"] = json!("/dir");
    let jobs = Arc::new(std::sync::Mutex::new(vec![job(1, "new.jpg", "upload", "transferring"), other]));
    let fake = Fake::start(with_jobs(jobs.clone()));
    let (drive, cx) = fake.open(cx);
    until("the row", &drive, cx, |d| rows(d) == ["dir", "new.jpg", "a.txt", "b.txt"] && d.can_write());
    assert_eq!(spot("row-1", cx).label, "new.jpg, Uploading, 50 %, not in the vault yet");
    // It is no file yet: nothing changes it.
    press("row-1", cx);
    cx.simulate_keystrokes("delete f2");
    drive.read_with(cx, |d, _| assert!(!d.dialogs.is_open()));
    assert_eq!(fake.count(|r| text(r, "view") == "trashItem"), 0);
}

#[gpui::test]
fn a_file_is_read_back_from_the_panel(cx: &mut TestAppContext) {
    let damaged = Arc::new(AtomicU32::new(0));
    let bad = damaged.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "verify" if bad.load(Ordering::SeqCst) == 1 => Ok(json!({"version": "v", "verified": false, "problem": "a part is damaged"})),
        "verify" => Ok(json!({"version": "v", "verified": true, "problem": null})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    cx.simulate_resize(size(px(1180.), px(1200.)));
    opened(&drive, cx);
    let mark = |d: &Drive| d.evidence(&file("a.txt"))[3].mark;
    press("row-1", cx);
    assert!(drive.read_with(cx, |d, _| mark(d)) == Mark::Hollow);
    press("verify", cx);
    until("the proof", &drive, cx, |d| mark(d) == Mark::Filled);
    damaged.store(1, Ordering::SeqCst);
    press("verify", cx);
    until("the damage", &drive, cx, |d| mark(d) == Mark::Failed && d.toasts.last().is_some_and(|x| x.failed));
    // What the daemon kept shows as well after a new start of the window.
    let mut kept = file("a.txt");
    kept["version"] = json!("other");
    kept["checked"] = json!({"at": 1, "ok": true, "problem": null});
    assert!(drive.read_with(cx, |d, _| d.evidence(&kept)[3].mark) == Mark::Filled);
    press("side-rename", cx);
    drive.read_with(cx, |d, _| assert!(d.names(Some("a.txt"))));
}

#[gpui::test]
fn an_older_version_downloads(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("row-1", cx);
    drive.update_in(cx, |d, window, cx| d.act(browse::Act::Versions, window, cx));
    until("the versions", &drive, cx, |d| d.dialogs.is_open());
    press("version-get-2", cx);
    cx.simulate_path_prompt_response(|_| Some(vec!["/tmp".into()]));
    until("the download", &drive, cx, |_| !asks(&fake, "download").is_empty());
    let r = &asks(&fake, "download")[0];
    assert_eq!((&r["id"], &r["version"], &r["dest"]), (&json!("a.txt"), &json!("2"), &json!("/tmp")));
}

#[gpui::test]
fn moving_takes_a_choice_and_a_button(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("row-1", cx);
    drive.update(cx, |d, cx| d.show_move(cx));
    until("the folders", &drive, cx, |d| d.dialogs.is_open());
    // They are at the top now, so that is no choice.
    press("modal-ok", cx);
    pause(cx, 100);
    assert_eq!(fake.count(|r| text(r, "view") == "moveItem"), 0);
    // A press on a folder opens the next column and chooses it.
    press("to-0-0", cx);
    drive.read_with(cx, |d, _| assert_eq!(d.chosen_folder(), Some(("dir".into(), true))));
    // Letters go to the filter, which lists the folders with their place.
    cx.simulate_input("nothing like it");
    assert!(spots("to-0-0", cx).is_empty() && spots("to-0", cx).is_empty());
    press("modal-ok", cx);
    pause(cx, 100);
    assert_eq!(fake.count(|r| text(r, "view") == "moveItem"), 0);
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("DI");
    assert_eq!(spot("to-0", cx).label, "dir");
    assert!(spots("to-1", cx).is_empty());
    cx.simulate_keystrokes("enter");
    until("the move", &drive, cx, |_| fake.count(|r| text(r, "view") == "moveItem") == 1);
}

#[gpui::test]
fn a_file_is_dragged_onto_a_folder(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let drag = |from: &str, to: &str, cx: &mut VisualTestContext| {
        let (a, b) = (spot(from, cx).at.center(), spot(to, cx).at.center());
        let left = gpui::MouseButton::Left;
        cx.simulate_mouse_down(a, left, Modifiers::default());
        cx.simulate_mouse_move(a + gpui::point(px(8.), px(8.)), left, Modifiers::default());
        cx.simulate_mouse_move(b, left, Modifiers::default());
        cx.simulate_mouse_move(b + gpui::point(px(1.), px(0.)), left, Modifiers::default());
        cx.simulate_mouse_up(b, left, Modifiers::default());
        cx.run_until_parked();
    };
    let moved = || asks(&fake, "view").into_iter().filter(|r| r["view"] == "moveItem").map(|r| r["params"].clone()).collect::<Vec<_>>();
    // A file is no place, and neither is the folder that holds it.
    drag("row-1", "row-2", cx);
    drag("row-1", "root", cx);
    pause(cx, 100);
    assert!(moved().is_empty());
    // Both selected ones go into the folder.
    press("row-1", cx);
    cx.simulate_keystrokes("shift-down");
    drag("row-2", "row-0", cx);
    until("the move", &drive, cx, |_| moved().len() == 1);
    assert_eq!(moved()[0], json!({"ids": ["a.txt", "b.txt"], "folder": "dir"}));
    until("the files again", &drive, cx, |d| d.list.rows.len() == 3);
    // The folder among the tiles is a place too, but not for itself.
    drag("row-0", "tile-0", cx);
    drag("row-1", "tile-0", cx);
    until("the second move", &drive, cx, |_| moved().len() == 2);
    assert_eq!(moved()[1]["ids"], json!(["a.txt"]));
}

#[gpui::test]
fn every_key_of_the_list_works(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let modal = |cx: &mut VisualTestContext| drive.read_with(cx, |d, _| d.dialogs.open().map(|o| std::mem::discriminant(&o.modal)));
    cx.simulate_keystrokes("ctrl-/");
    assert!(modal(cx) == Some(std::mem::discriminant(&Modal::Keys)));
    // Behind a dialog the keys of the page do nothing.
    cx.simulate_keystrokes("ctrl-shift-n");
    assert!(modal(cx) == Some(std::mem::discriminant(&Modal::Keys)));
    cx.simulate_keystrokes("escape ctrl-shift-n");
    drive.read_with(cx, |d, _| assert!(d.names(None) && !d.dialogs.is_open()));
    cx.simulate_keystrokes("escape ctrl-u");
    assert!(cx.did_prompt_for_paths());
    let before = asks(&fake, "refresh").len();
    cx.simulate_keystrokes("f5");
    until("the news", &drive, cx, |_| asks(&fake, "refresh").len() > before);
    // Letters go to a name, and Ctrl+C takes its path.
    cx.simulate_keystrokes("b ctrl-c");
    assert_eq!(clipboard(cx), "/b.txt");
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    assert_eq!(clipboard(cx), "/dir\n/a.txt\n/b.txt");
    cx.simulate_keystrokes("ctrl-l");
    drive.read_with(cx, |d, _| assert!(d.phase == Phase::Locked && d.list.rows.is_empty()));
    until("the lock", &drive, cx, |_| asks(&fake, "lock").len() == 1);
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
}

#[gpui::test]
fn the_grid_is_sorted_and_stays_so(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("view", cx);
    press("by-time", cx);
    drive.read_with(cx, |d, _| assert!(!d.tiles && d.list.sort.0 == By::Time));
    let sort = drive.read_with(cx, |d, _| d.list.sort);
    pause(cx, 700);
    let kept = read(&fake.paths.state).shape;
    assert!(!kept.tiles && kept.sort == sort, "{kept:?}");
}

#[gpui::test]
fn giving_up_a_name_drops_its_check(cx: &mut TestAppContext) {
    let fake = Fake::start(tests::slow("preflight", 300));
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("new-folder", cx);
    cx.simulate_input("x");
    cx.simulate_keystrokes("enter escape");
    pause(cx, 600);
    assert_eq!(fake.count(|r| text(r, "view") == "newFolder"), 0);
    drive.read_with(cx, |d, _| assert!(rows(d).len() == 3 && d.naming.is_none() && d.toast().is_empty()));
}

#[gpui::test]
fn joining_outlives_the_network_and_ends_with_cancel(cx: &mut TestAppContext) {
    let away = Arc::new(AtomicU32::new(0));
    let now = away.clone();
    let ends = crate::ui::now() + 600;
    let fake = Fake::start(move |r| match text(r, "op") {
        "status" => Ok(json!({"vault": null, "pairingCode": "ABCD", "pairingExpiresAt": ends})),
        "pair-status" if now.load(Ordering::SeqCst) == 1 => Err("the service is not reachable".into()),
        "pair-status" => Ok(json!({"state": "pending"})),
        _ => Ok(json!({})),
    });
    let (drive, cx) = fake.open(cx);
    until("the code", &drive, cx, |d| matches!(d.setup, Setup::Waiting { .. }));
    away.store(1, Ordering::SeqCst);
    until("the fault", &drive, cx, |d| d.join_problem.contains("not reachable"));
    pause(cx, 5000);
    drive.read_with(cx, |d, _| assert!(matches!(d.setup, Setup::Waiting { .. }) && d.join_ends == ends));
    away.store(0, Ordering::SeqCst);
    until("the network", &drive, cx, |d| d.join_problem.is_empty());
    press("back", cx);
    until("the end", &drive, cx, |d| d.setup == Setup::Choose && asks(&fake, "pair-cancel").len() == 1);
    // Nothing asks for it any more.
    pause(cx, 2200);
    let asked = asks(&fake, "pair-status").len();
    pause(cx, 2500);
    assert_eq!(asks(&fake, "pair-status").len(), asked);
}

#[gpui::test]
fn a_bucket_is_added_and_checked_at_once(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "coverage" => Ok(json!({"targets": [{"targetId": "main", "role": "primary", "location": "s3://bucket/files"}]})),
        "access-check" => Ok(json!({"checks": [{"lastCheck": {"passed": true}}]})),
        "access-list" => Ok(json!({"paths": []})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-storage", cx);
    until("the places", &drive, cx, |d| !d.coverage["targets"].is_null());
    press("add-access", cx);
    press("Use s3://bucket/files", cx);
    for words in ["https://s3.example", "", "reader", "a secret"] {
        cx.simulate_input(words);
        if words.is_empty() {
            // The region may stay empty; Tab goes on.
            cx.simulate_keystrokes("tab");
        } else if words == "https://s3.example" {
            cx.simulate_keystrokes("tab");
        } else {
            cx.simulate_keystrokes("enter");
        }
    }
    until("the check", &drive, cx, |d| says(d, "added and passed"));
    let r = &asks(&fake, "access-add")[0];
    assert_eq!((&r["source"], &r["endpoint"], &r["accessKey"], &r["secretKey"]), (&json!("s3://bucket/files"), &json!("https://s3.example"), &json!("reader"), &json!("a secret")));
    assert_eq!(asks(&fake, "access-check")[0]["name"], r["name"]);
    drive.read_with(cx, |d, cx| assert_eq!(d.fields.secret.read(cx).text(), ""));
}

#[gpui::test]
fn a_lost_kit_is_replaced(cx: &mut TestAppContext) {
    let step = Arc::new(std::sync::Mutex::new("none"));
    let now = step.clone();
    let fake = Fake::start(move |r| {
        let mut step = now.lock().unwrap();
        match text(r, "op") {
            "recovery-key" => return Ok(json!({"step": *step, "covered": 3, "outstanding": 5})),
            "recovery-key-begin" => *step = "test",
            "recovery-key-cancel" => *step = "none",
            "recovery-key-finish" => {
                drop(step);
                std::thread::sleep(Duration::from_millis(300));
                *now.lock().unwrap() = "none";
            }
            _ => return vault(r),
        }
        Ok(json!({}))
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-settings", cx);
    let kit = fake.paths.state.join("new-kit.txt");
    std::fs::write(&kit, "kit").unwrap();
    let begin = |cx: &mut VisualTestContext| {
        press("new-kit", cx);
        press("modal-ok", cx);
        let kit = kit.clone();
        cx.simulate_new_path_selection(move |_| Some(kit));
        until("the first step", &drive, cx, |d| !d.dialogs.is_open() && d.recovery["step"] == "test");
    };
    begin(cx);
    assert_eq!(spot("kit", cx).label, "New kit not opened");
    press("cancel-kit", cx);
    until("the old one", &drive, cx, |d| d.recovery["step"] == "none" && d.new_kit.is_none());
    begin(cx);
    press("finish-kit", cx);
    drive.read_with(cx, |d, _| assert!(d.runs("finish-kit")));
    until("the new one", &drive, cx, |d| says(d, "The new kit opens everything") && d.recovery["step"] == "none");
    assert_eq!(asks(&fake, "recovery-key-finish")[0]["path"], json!(kit));
}

#[gpui::test]
fn one_owner_device_is_told_and_another_asks(cx: &mut TestAppContext) {
    let answer = Arc::new(std::sync::Mutex::new("pending"));
    let now = answer.clone();
    let fake = Fake::start(move |r| match (text(r, "op"), text(r, "view")) {
        (_, "vault") => Ok(json!({"vaultId": "0123456789", "root": "top", "name": "Files", "owner": false, "ownerDevices": 1, "contribute": true, "recovery": "recovery-ready"})),
        ("ask-owner", _) => Ok(json!({"request": "r", "code": "WXYZ", "expiresAt": 4_000_000_000_u64})),
        ("owner-status", _) => Ok(json!({"state": *now.lock().unwrap()})),
        ("devices", _) => Ok(json!({"devices": []})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    assert_eq!(spot("nav-devices", cx).label, "Devices, one full access");
    press("nav-devices", cx);
    until("the page", &drive, cx, |d| d.unread.is_none());
    press("ask-owner", cx);
    until("the code", &drive, cx, |d| d.dialogs.is_open());
    pause(cx, 3200);
    drive.read_with(cx, |d, _| assert!(d.dialogs.is_open()));
    *answer.lock().unwrap() = "owner";
    until("the answer", &drive, cx, |d| !d.dialogs.is_open() && says(d, "has full access now"));
}

#[gpui::test]
fn a_new_device_gets_full_access_unless_it_is_turned_off(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "pairings" => Ok(json!({"pairings": [{"request": "r1", "device": "d2", "platform": "linux", "capabilities": "read,contribute,manage,derive,verify", "expiresAt": 4_000_000_000_u64}]})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-devices", cx);
    until("the request", &drive, cx, |d| !d.pairings.is_empty());
    for (n, given) in [31, 27].into_iter().enumerate() {
        press("approve-0", cx);
        cx.simulate_input("CODE");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("Laptop");
        if given == 27 {
            press("approve-owner", cx);
        }
        press("modal-ok", cx);
        until("the approval", &drive, cx, |d| !d.dialogs.is_open());
        assert_eq!(asks(&fake, "approve")[n]["capabilities"], json!(given));
        until("the page again", &drive, cx, |d| !d.pairings.is_empty() && !d.runs("r1"));
    }
}

#[gpui::test]
fn full_access_later_needs_the_right_device_and_code(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "devices" => Ok(json!({"devices": [{"device": "d2", "label": "Laptop", "state": "current", "capabilities": "read,contribute"}]})),
        "pairings" => Ok(json!({"pairings": [{"request": "r1", "device": "d2", "platform": "linux", "capabilities": "read,contribute,manage", "expiresAt": 1}]})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-devices", cx);
    until("the request", &drive, cx, |d| !d.pairings.is_empty() && !d.devices.is_empty());
    press("approve-0", cx);
    assert!(spots("approve-owner", cx).is_empty(), "the request is the choice");
    cx.simulate_input("CODE");
    cx.simulate_keystrokes("enter");
    until("the approval", &drive, cx, |d| !d.dialogs.is_open());
    let r = &asks(&fake, "approve")[0];
    assert_eq!((&r["code"], &r["label"], &r["capabilities"]), (&json!("CODE"), &json!("Laptop"), &json!(7)));
}

#[gpui::test]
fn a_history_that_splits_shows_nothing_but_the_decision(cx: &mut TestAppContext) {
    let decided = Arc::new(AtomicU32::new(0));
    let now = decided.clone();
    let (a, b) = ("a".repeat(64), "b".repeat(64));
    let keep = a.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "status" => Ok(json!({"vault": "v", "locked": false, "online": true, "head": 5, "securityWarning": if now.load(Ordering::SeqCst) == 1 { Value::Null } else { json!("the history forks") }})),
        "history" => Ok(json!({"kind": "fork", "owner": true, "forkPoint": 3, "last": {"revision": 4, "digest": b}, "choices": [
            {"keep": {"revision": 5, "digest": a}, "abandon": [{"revision": 4, "digest": "x"}], "confirm": "abandon 4", "hasLast": false, "revisions": [{"revision": 5, "device": "0011223344", "createdAt": 1, "names": ["x.txt"]}]},
            {"keep": {"revision": 4, "digest": b}, "abandon": [{"revision": 5, "digest": "x"}], "confirm": "abandon 5", "hasLast": true, "revisions": []}]})),
        "history-resolve" => {
            now.store(1, Ordering::SeqCst);
            Ok(json!({}))
        }
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the choices", &drive, cx, |d| d.history["choices"].is_array());
    // Nothing of the vault stands beside it, and no key reaches it.
    assert!(spots("root", cx).is_empty() && spots("row-0", cx).is_empty() && spots("upload", cx).is_empty());
    press("keep-0", cx);
    cx.simulate_keystrokes("enter");
    cx.simulate_input("abandon");
    press("modal-ok", cx);
    pause(cx, 100);
    assert!(asks(&fake, "history-resolve").is_empty());
    press("Words that confirm it", cx);
    cx.simulate_keystrokes("end");
    cx.simulate_input(" 4");
    press("modal-ok", cx);
    until("the files", &drive, cx, |d| !d.undecided() && d.list.rows.len() == 3);
    let r = &asks(&fake, "history-resolve")[0];
    assert_eq!((&r["keep"], &r["confirm"]), (&json!(keep), &json!("abandon 4")));
    assert!(!spots("row-0", cx).is_empty());
}

#[gpui::test]
fn a_hidden_field_shows_its_text_and_the_caps_lock(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| if text(r, "op") == "status" { Ok(json!({"vault": "v", "locked": true})) } else { vault(r) });
    let (drive, cx) = fake.open(cx);
    until("the card", &drive, cx, |d| d.phase == Phase::Locked);
    cx.simulate_input("secret");
    drive.read_with(cx, |d, cx| assert!(!d.fields.unlock.read(cx).is_revealed()));
    press("eye", cx);
    drive.read_with(cx, |d, cx| assert!(d.fields.unlock.read(cx).is_revealed()));
    cx.simulate_capslock_change(true);
    assert_eq!(spots("caps", cx).len(), 1);
    cx.simulate_capslock_change(false);
    assert!(spots("caps", cx).is_empty());
    // It hides again with the end of the entry.
    drive.update(cx, |d, cx| d.fields.unlock.update(cx, |f, cx| f.clear(cx)));
    drive.read_with(cx, |d, cx| assert!(!d.fields.unlock.read(cx).is_revealed()));
}

/// What the views were asked with, by the name of the view.
fn views(fake: &Fake, view: &str) -> Vec<Value> {
    asks(fake, "view").into_iter().filter(|r| r["view"] == view).map(|r| r["params"].clone()).collect()
}

#[gpui::test]
fn the_newest_files_have_a_list_of_their_own(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "view") {
        "recent" => {
            let of = |n: &str| json!({"id": n, "name": n, "kind": "file", "version": n, "revision": 1, "path": format!("/dir/{n}"), "parent": "dir", "at": 1, "device": "Laptop"});
            Ok(json!({"entries": [of("new.txt"), of("a.txt")]}))
        }
        "search" => Ok(json!({"total": 1340, "entries": [file("z.txt"), file("m.txt")], "coverage": {"indexed": 1, "total": 1}})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-recent", cx);
    until("the newest", &drive, cx, |d| rows(d) == ["new.txt", "a.txt"]);
    // They keep the order in which they came until a heading sorts them.
    press("by-name", cx);
    drive.read_with(cx, |d, _| assert_eq!(rows(d), ["a.txt", "new.txt"]));
    // Nothing is added there, and a new revision reads the list again.
    drive.read_with(cx, |d, _| assert!(!d.can_add()));
    let before = views(&fake, "recent").len();
    drive.update(cx, |d, cx| d.load(cx));
    until("another reading", &drive, cx, |d| views(&fake, "recent").len() > before && d.list.rows.len() == 2);
    // The folder is as it was, and its search stays in it when asked to.
    press("root", cx);
    press("row-0", cx);
    until("the folder", &drive, cx, |d| rows(d) == ["inner.txt"]);
    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_input("txt");
    until("the matches", &drive, cx, |d| rows(d) == ["z.txt", "m.txt"]);
    assert_eq!(spot("matches", cx).label, "The first 2 of 1340 matches on this device");
    press("only-here", cx);
    until("the narrow search", &drive, cx, |_| views(&fake, "search").iter().any(|p| p["under"] == "dir"));
    press("by-name", cx);
    drive.read_with(cx, |d, _| assert_eq!(rows(d), ["m.txt", "z.txt"]));
}

#[gpui::test]
fn the_trash_empties_with_one_confirmation(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "view") {
        "trashList" => Ok(json!({"size": 7000, "items": [{"id": "x", "name": "x.txt", "kind": "file", "from": "/", "at": 1, "trashed": 11, "size": 3000, "daysLeft": 9}, {"id": "y", "name": "y.txt", "kind": "file", "from": "/", "at": 1, "trashed": 12, "size": 4000, "daysLeft": 9}]})),
        "untrashItem" if r["params"]["keepBoth"] != true => Err("a sibling named x.txt already exists".into()),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-trash", cx);
    until("the trash", &drive, cx, |d| d.trash.len() == 2);
    // A name that is taken is a question and no failure.
    press("restore-0", cx);
    until("the question", &drive, cx, |d| d.dialogs.is_open());
    press("modal-ok", cx);
    until("the return", &drive, cx, |d| !d.dialogs.is_open());
    assert_eq!(views(&fake, "untrashItem")[1], json!({"id": "x", "keepBoth": true}));
    press("empty-trash", cx);
    // Enter does not delete.
    cx.simulate_keystrokes("enter");
    pause(cx, 50);
    assert!(views(&fake, "purgeItem").is_empty());
    press("modal-ok", cx);
    until("the end", &drive, cx, |d| !d.dialogs.is_open());
    assert_eq!(views(&fake, "purgeItem"), [json!({"ids": ["x", "y"], "trashed": [11, 12]})]);
    until("the page again", &drive, cx, |d| d.trash.len() == 2);
    press("row-1", cx);
    press("purge-1", cx);
    // The message names the item.
    assert!(!spots("Delete y.txt forever?", cx).is_empty());
    press("modal-ok", cx);
    until("one more", &drive, cx, |d| !d.dialogs.is_open());
    assert_eq!(views(&fake, "purgeItem")[1], json!({"id": "y", "trashed": 12}));
}

#[gpui::test]
fn one_old_version_goes_alone(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("row-1", cx);
    drive.update_in(cx, |d, window, cx| d.act(browse::Act::Versions, window, cx));
    until("the versions", &drive, cx, |d| d.dialogs.is_open());
    // The current one cannot go.
    assert!(spots("version-purge-0", cx).is_empty());
    press("version-purge-1", cx);
    press("modal-ok", cx);
    until("the end", &drive, cx, |_| views(&fake, "purgeItem").len() == 1);
    assert_eq!(views(&fake, "purgeItem")[0], json!({"id": "a.txt", "version": "1"}));
}

#[gpui::test]
fn a_move_asks_about_a_taken_name(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "view") {
        "preflight" => Ok(json!({"names": r["params"]["names"].as_array().unwrap().iter().map(|n| json!({"name": n, "state": if n == "a.txt" { "identical" } else { "ok" }})).collect::<Vec<_>>()})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let go = |cx: &mut VisualTestContext| {
        drive.update(cx, |d, cx| d.move_to(["a.txt", "b.txt"].map(|n| (n.to_string(), n.to_string())).to_vec(), Some("top".into()), "dir".into(), cx));
        until("the question", &drive, cx, |d| d.dialogs.is_open());
    };
    go(cx);
    assert!(views(&fake, "moveItem").is_empty());
    press("skip", cx);
    until("the others", &drive, cx, |_| views(&fake, "moveItem").len() == 1);
    assert_eq!(views(&fake, "moveItem")[0], json!({"ids": ["b.txt"], "folder": "dir"}));
    until("the files", &drive, cx, |d| d.list.rows.len() == 3);
    go(cx);
    press("both", cx);
    until("both", &drive, cx, |_| views(&fake, "moveItem").len() == 2);
    assert_eq!(views(&fake, "moveItem")[1], json!({"ids": ["a.txt", "b.txt"], "folder": "dir", "keepBoth": ["a.txt"]}));
}

#[gpui::test]
fn a_waiting_device_shows_on_every_page(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "pairings" => Ok(json!({"pairings": [{"request": "r1", "platform": "linux", "capabilities": "read", "expiresAt": 1}]})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    until("the request", &drive, cx, |d| !d.pairings.is_empty());
    press("see-devices", cx);
    drive.read_with(cx, |d, _| assert!(d.view == View::Devices));
    assert!(spots("see-devices", cx).is_empty());
}

#[gpui::test]
fn some_items_of_the_trash_go_together(cx: &mut TestAppContext) {
    let items: Vec<Value> = (0..250).map(|i| json!({"id": format!("i{i}"), "name": format!("n{i}"), "kind": "file", "from": "/", "at": 1, "trashed": i, "size": 1000, "daysLeft": 9})).collect();
    let fake = Fake::start(move |r| match text(r, "view") {
        "trashList" => Ok(json!({"size": 250_000, "items": items})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-trash", cx);
    until("the trash", &drive, cx, |d| d.trash.len() == 250);
    // One is selected at once, and only the rows in view are built.
    drive.read_with(cx, |d, _| assert!(d.list.selected.contains("i0")));
    assert!(!spots("row-0", cx).is_empty() && spots("row-200", cx).is_empty());
    cx.simulate_keystrokes("end");
    assert!(!spots("row-249", cx).is_empty());
    cx.simulate_keystrokes("home");
    cx.simulate_keystrokes("shift-down");
    press("restore-marked", cx);
    until("the return", &drive, cx, |_| views(&fake, "untrashItem").len() == 1);
    assert_eq!(views(&fake, "untrashItem")[0], json!({"ids": ["i0", "i1"], "keepBoth": true}));
    press("purge-marked", cx);
    press("modal-ok", cx);
    until("the end", &drive, cx, |_| views(&fake, "purgeItem").len() == 1);
    assert_eq!(views(&fake, "purgeItem")[0], json!({"ids": ["i0", "i1"], "trashed": [0, 1]}));
}

#[gpui::test]
fn a_notice_leads_to_the_transfers(cx: &mut TestAppContext) {
    let locked = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let shut = locked.clone();
    let fake = Fake::start(move |r| {
        let mut a = vault(r)?;
        if text(r, "op") == "status" {
            a["locked"] = json!(shut.load(Ordering::SeqCst));
        }
        Ok(a)
    });
    let (drive, cx) = fake.open(cx);
    until("the lock", &drive, cx, |d| d.phase == Phase::Locked);
    drive.update(cx, |d, cx| d.open_page("transfers", cx));
    locked.store(false, Ordering::SeqCst);
    until("the transfers", &drive, cx, |d| d.phase == Phase::Open && d.view == View::Transfers);
    press("root", cx);
    drive.update(cx, |d, cx| d.open_page("transfers", cx));
    drive.read_with(cx, |d, _| assert!(d.view == View::Transfers));
}

#[gpui::test]
fn files_dropped_on_a_folder_go_into_it(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let drop_on = |name: &str, cx: &mut VisualTestContext| {
        let position = spot(name, cx).at.center();
        let paths = gpui::ExternalPaths(vec![std::path::PathBuf::from("/tmp/letter.txt")].into());
        cx.simulate_event(gpui::FileDropEvent::Entered { position, paths });
        cx.simulate_event(gpui::FileDropEvent::Pending { position });
        cx.simulate_event(gpui::FileDropEvent::Submit { position });
        cx.run_until_parked();
    };
    for (n, (name, folder)) in [("row-0", "dir"), ("tile-0", "dir"), ("row-1", "top"), ("root", "top")].into_iter().enumerate() {
        drop_on(name, cx);
        until("the upload", &drive, cx, |_| asks(&fake, "upload-tree").len() == n + 1);
        assert_eq!(asks(&fake, "upload-tree")[n]["destId"], folder, "{name}");
        until("the files again", &drive, cx, |d| d.list.rows.len() == 3);
    }
}

#[gpui::test]
fn a_long_reading_shows_how_far_it_is_and_stops(cx: &mut TestAppContext) {
    let stop = Arc::new(AtomicU32::new(0));
    let stopped = stop.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "upload-tree" => {
            while stopped.load(Ordering::SeqCst) == 0 {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err("stopped".into())
        }
        "upload-progress" => {
            if r["stop"] == true {
                stopped.store(1, Ordering::SeqCst);
            }
            Ok(json!({"files": 1200, "folders": 3}))
        }
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    assert!(spots("gather", cx).is_empty());
    drive.update(cx, |d, cx| d.upload(vec!["/tmp/much".into()], "top".into(), cx));
    until("how far it is", &drive, cx, |d| d.gather_words().is_some());
    assert_eq!(spot("gather", cx).label, "Preparing 1200 files in 3 folders");
    press("stop-gather", cx);
    until("the end", &drive, cx, |d| d.toast() == "Stopped. No file was uploaded.");
    assert!(spots("gather", cx).is_empty());
    let (watch, asked) = (asks(&fake, "upload-tree")[0]["watch"].clone(), asks(&fake, "upload-progress"));
    assert!(!watch.is_null() && asked.iter().all(|r| r["watch"] == watch));
}

#[gpui::test]
fn a_taken_name_is_asked_about_with_both_sides(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match (text(r, "op"), text(r, "collision")) {
        ("upload-tree", "ask") => {
            let one = |name: &str| json!({"path": format!("/tmp/{name}"), "folder": "top", "same": true, "size": 2000, "mtimeMs": 1000, "existing": {"name": name, "folder": false, "size": 7, "mtimeMs": 1000}});
            Ok(json!({"jobs": [5], "unchanged": 1, "skipped": [], "asked": [one("a.txt"), one("b.txt")]}))
        }
        ("upload-tree", _) => Ok(json!({"jobs": [6, 7], "unchanged": 0, "skipped": [], "asked": []})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    drive.update(cx, |d, cx| d.upload(vec!["/tmp/a.txt".into(), "/tmp/b.txt".into(), "/tmp/c.txt".into()], "top".into(), cx));
    until("the question", &drive, cx, |d| d.dialogs.is_open());
    drive.read_with(cx, |d, _| {
        assert_eq!(d.toast(), "Uploading 1 file. 1 file is in the vault already.");
        let Modal::Clashes { list, .. } = &d.dialogs.open().unwrap().modal else { panic!() };
        assert!(list[0].facts[0].starts_with("7 B, ") && list[0].facts[1].starts_with("2"), "{:?}", list[0].facts);
    });
    press("all", cx);
    press("both", cx);
    until("the answer", &drive, cx, |_| asks(&fake, "upload-tree").len() == 2);
    let second = &asks(&fake, "upload-tree")[1];
    assert_eq!((&second["sources"], &second["collision"], &second["destId"]), (&json!(["/tmp/a.txt", "/tmp/b.txt"]), &json!("keepBoth"), &json!("top")));
}

/// Two folders, one in the other.
fn deep(r: &Value) -> Reply {
    match (text(r, "view"), text(&r["params"], "id")) {
        ("folders", _) => Ok(json!({"folders": [{"id": "top", "name": "", "parent": null}, {"id": "dir", "name": "dir", "parent": "top"}, {"id": "in", "name": "in", "parent": "dir"}]})),
        ("folder", "in") => Ok(json!({"id": "in", "path": [{"id": "dir", "name": "dir"}, {"id": "in", "name": "in"}], "entries": [file("deep.txt")]})),
        _ => vault(r),
    }
}

#[gpui::test]
fn the_keyboard_sorts_and_goes_through_the_columns(cx: &mut TestAppContext) {
    let fake = Fake::start(deep);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    // Tab goes round; Enter sorts on the heading that has the focus.
    let mut round = 0;
    while drive.read_with(cx, |d, _| d.list.sort.0 != By::Size) {
        round += 1;
        assert!(round < 60, "no way to the heading");
        cx.simulate_keystrokes("tab");
        let on_heading = drive.update_in(cx, |d, window, _| !d.list_focus.is_focused(window) && !d.root.is_focused(window));
        // Only what is no button of another kind is pressed.
        if on_heading && focused_name(cx).starts_with("Sort by Size") {
            cx.simulate_keystrokes("enter");
            cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
            cx.run_until_parked();
        }
    }
    assert!(spot("by-size", cx).label.contains("now"), "{}", spot("by-size", cx).label);

    round = 0;
    while !drive.update_in(cx, |d, window, _| d.list_focus.is_focused(window)) {
        round += 1;
        assert!(round < 60, "no way to the columns");
        cx.simulate_keystrokes("tab");
    }
    // Right goes into a folder, where the first row is selected; left goes
    // back to it.
    cx.simulate_keystrokes("home right");
    until("the folder", &drive, cx, |d| rows(d) == ["inner.txt"] && d.list.selected.contains("inner.txt"));
    assert_eq!(spot("in-0-0", cx).label, "dir");
    cx.simulate_keystrokes("left");
    until("the top", &drive, cx, |d| rows(d).len() == 3 && d.list.selected.contains("dir"));
    assert!(spots("in-0-0", cx).is_empty());
}

/// What a screen reader says of the control that has the keyboard, or of
/// the line in it that the arrows stand on.
fn focused_name(cx: &mut VisualTestContext) -> String {
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    let tree: Value = serde_json::from_str(&cx.update(|window, _| window.debug_a11y_tree_json()).unwrap()).unwrap();
    let id = tree["active_descendant_focus"].as_str().or(tree["gpui_focus"].as_str()).unwrap_or("");
    text(&tree["nodes"][id]["aria"], "label").to_string()
}

#[gpui::test]
fn everything_grows_with_the_text(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    let first = spot("row-1", cx).at;
    cx.simulate_keystrokes("ctrl-+ ctrl-+ ctrl-+ ctrl-+ ctrl-+ ctrl-+ ctrl-+");
    // The lines around a row stay thin.
    let twice = spot("row-1", cx).at;
    assert!(twice.size.height >= first.size.height * 2.);
    drive.read_with(cx, |d, _| assert!(d.zoom == 200 && d.scale == 2. && d.toast() == "Text at 200 %."));
    pause(cx, 700);
    assert_eq!(read(&fake.paths.state).shape.zoom, 200);
    cx.simulate_keystrokes("ctrl-0");
    assert_eq!(spot("row-1", cx).at, first);
}

#[gpui::test]
fn a_repair_says_who_loses_what_and_why_a_way_is_closed(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "status" => Ok(json!({"vault": "v", "locked": false, "online": true, "head": 5, "securityWarning": "security warning: revision 5 cannot be applied"})),
        "history" => Ok(json!({"kind": "repair", "owner": true, "last": {"revision": 4, "digest": "b"}, "bad": {"revision": 5, "digest": "c", "device": "00", "label": "Old laptop", "reason": "the device may not write"}, "choices": [
            {"keep": {"revision": 4, "digest": "b"}, "abandon": [{"revision": 5, "digest": "c"}, {"revision": 6, "digest": "d"}], "confirm": "abandon 5 6", "hasLast": true, "revisions": [], "removes": [{"device": "00", "owner": true, "label": "Old laptop"}]},
            {"keep": {"revision": 3, "digest": "a"}, "abandon": [], "confirm": "abandon 4", "revisions": [], "removes": [], "refused": "this device would lose its right"}]})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the choices", &drive, cx, |d| d.history["choices"].is_array());
    assert_eq!(spots("This history cannot be trusted", cx).len(), 1);
    // The way that is refused opens nothing.
    press("keep-1", cx);
    drive.read_with(cx, |d, _| assert!(!d.dialogs.is_open()));
    press("keep-0", cx);
    drive.read_with(cx, |d, _| {
        let Modal::Decide { gone, .. } = &d.dialogs.open().unwrap().modal else { panic!() };
        assert_eq!(gone, "5 and 6");
    });
}

#[gpui::test]
fn an_upload_without_its_folder_gets_another(cx: &mut TestAppContext) {
    let mut lost = job(1, "a.jpg", "upload", "blocked");
    lost["reason"] = json!("missing destination: /Gone");
    let mut taken = job(2, "b.jpg", "upload", "blocked");
    taken["reason"] = json!("name collision: b.jpg is there already");
    let jobs = Arc::new(std::sync::Mutex::new(vec![lost, taken]));
    let fake = Fake::start(with_jobs(jobs));
    let (drive, cx) = fake.open(cx);
    until("the jobs", &drive, cx, |d| d.can_write() && !d.folders.path("dir").is_empty() && !d.jobs.is_empty());
    press("nav-transfers", cx);
    assert!(spots("retry-1", cx).is_empty() && spots("retry-2", cx).is_empty());
    press("job-place-1", cx);
    until("the folders", &drive, cx, |d| d.dialogs.is_open());
    cx.simulate_input("dir");
    assert_eq!(spot("modal-ok", cx).label, "Upload here");
    press("modal-ok", cx);
    // The answer closes the dialog, which covers the other buttons.
    until("the other place", &drive, cx, |d| asks(&fake, "redirect").len() == 1 && !d.dialogs.is_open());
    press("job-both-2", cx);
    until("both", &drive, cx, |_| asks(&fake, "redirect").len() == 2);
    press("job-version-2", cx);
    until("the version", &drive, cx, |_| asks(&fake, "redirect").len() == 3);
    let r = asks(&fake, "redirect");
    assert_eq!((&r[0]["job"], &r[0]["to"]), (&json!(1), &json!("/dir")));
    assert_eq!((&r[1]["job"], &r[1]["keepBoth"], &r[2]["newVersion"]), (&json!(2), &json!(true), &json!(true)));
}

#[gpui::test]
fn the_space_and_the_backup_show(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "coverage" => Ok(json!({"targets": [{"targetId": "main", "role": "primary", "kind": "s3", "lag": 0, "covered": 3}],
            "usage": {"usedBytes": 8 << 20, "reservedBytes": 1 << 20, "quotaBytes": 10 << 20}, "databaseBackup": {"state": "off"}})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    until("the space", &drive, cx, |d| !d.coverage.is_null());
    assert_eq!(spot("tight", cx).label, "90 % of the space used");
    press("tight", cx);
    assert_eq!(spot("space", cx).label, "8.0 MiB of 10.0 MiB used");
    assert!(spot("backup", cx).label.starts_with("Database backup: off."));
}

#[gpui::test]
fn the_menu_of_a_folder_chooses_its_storage(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match (text(r, "op"), text(r, "view")) {
        ("coverage", _) => Ok(json!({"targets": [
            {"targetId": "a", "role": "primary", "state": "active"}, {"targetId": "b", "role": "replica", "state": "active"},
            {"targetId": "old", "role": "replica", "state": "draining"}],
            "placement": {"spread": true, "copies": 1, "shortObjects": 0, "shortBytes": 0}})),
        ("view", "folderPlacement") => Ok(json!({"own": [], "targets": ["a"], "from": "/", "mayChange": true})),
        ("view", "placeFolder") => Ok(json!({"revision": 9})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    until("the places", &drive, cx, |d| d.coverage["placement"]["spread"] == true);
    let folder = drive.read_with(cx, |d, _| d.list.rows.iter().find(|e| list::is_folder(e)).unwrap().clone());
    drive.update(cx, |d, cx| d.show_routing(&folder, cx));
    until("the dialog", &drive, cx, |d| d.dialogs.is_open());
    press("place-2", cx);
    press("modal-ok", cx);
    until("the choice", &drive, cx, |d| !d.dialogs.is_open());
    let sent = asks(&fake, "view").into_iter().find(|r| r["view"] == "placeFolder").unwrap();
    assert_eq!(sent["params"]["targets"], json!(["b"]));
    assert_eq!(sent["params"]["id"], folder["id"]);
}

#[gpui::test]
fn spread_storage_is_not_called_a_whole_vault(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "coverage" => Ok(json!({"targets": [
            {"targetId": "a", "role": "primary", "kind": "s3", "lag": 2, "covered": 1, "partial": true},
            {"targetId": "b", "role": "replica", "kind": "s3", "lag": 1, "covered": 2, "partial": true}],
            "placement": {"spread": true, "copies": 1, "shortObjects": 0, "shortBytes": 0}})),
        "access-list" => Ok(json!({"paths": [{"name": "a", "source": "/a", "lastCheck": {"at": 1, "passed": true, "covered": 1, "missing": 3, "sampled": 0}}],
            "together": {"at": 1, "passed": true, "covered": 2, "missing": 1, "problem": null}})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-storage", cx);
    until("the read paths", &drive, cx, |d| !d.together.is_null() && !d.coverage.is_null());
    let says = drive.read_with(cx, |d, _| storage::copies(d.coverage["targets"].as_array().unwrap(), &d.coverage["placement"], false));
    assert_eq!(says.1, "There is only one copy of each object");
    assert!(says.2.contains("every place that holds a part"));
    assert!(spot("together", cx).label.starts_with("All read paths together do not have everything"));
}

#[gpui::test]
fn an_owner_sends_the_keys_again(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "devices" => Ok(json!({"devices": [
            {"device": "aa", "label": "Old phone", "state": "revoked", "capabilities": "read"},
            {"device": "bb", "label": "Desk", "state": "current", "thisDevice": true, "capabilities": "read,contribute,manage"}]})),
        "send-keys" => Ok(json!({"sent": 2})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-settings", cx);
    press("nav-devices", cx);
    until("the devices", &drive, cx, |d| d.devices.len() == 2);
    assert!(spot("Removed", cx).at.origin.y > spot("send-keys", cx).at.origin.y);
    press("send-keys", cx);
    until("the keys", &drive, cx, |d| says(d, "The keys went to 2 devices."));
}

#[gpui::test]
fn a_file_without_a_preview_says_why(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match (text(r, "op"), text(r, "view")) {
        (_, "folder") => Ok(json!({"id": "top", "path": [], "entries": [
            {"id": "a.jpg", "name": "a.jpg", "kind": "file", "version": "v", "revision": 1, "media": "image"},
            {"id": "b.jpg", "name": "b.jpg", "kind": "file", "version": "w", "revision": 1, "media": "image"},
            {"id": "c.pdf", "name": "c.pdf", "kind": "file", "version": "x", "revision": 1, "media": "pdf-previews"}]})),
        ("preview-data", _) if r["path"] == "/c.pdf" => Ok(json!({"state": "none", "missing": "poppler-utils", "reason": "x"})),
        ("preview-data", _) if r["path"] == "/a.jpg" => Ok(json!({"state": "none", "reason": "the picture is damaged"})),
        ("preview-data", _) => Ok(json!({"state": "pending", "reason": null})),
        ("make-previews", _) => Ok(json!({"videos": 0, "pictures": 1, "asked": 1, "ready": 0, "waiting": 1, "failed": 0, "needPoppler": 1})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("row-0", cx);
    until("the reason", &drive, cx, |d| d.unpictured.contains_key("a.jpg/v/preview"));
    assert!(spots("make-previews", cx).is_empty());
    // The whole reason shows, on more than one line.
    until("the words", &drive, cx, |_| map::all().iter().any(|s| s.id == "no-picture" && s.at.size.height > gpui::px(30.)));
    assert!(spot("no-picture", cx).at.size.width < gpui::px(400.));
    press("row-1", cx);
    press("make-previews", cx);
    until("the request", &drive, cx, |d| says(d, "1 preview is being made. 1 PDF left out: install poppler\u{2011}utils for previews of PDF files here."));
    assert_eq!(asks(&fake, "make-previews")[0]["path"], "/b.jpg");
    // A PDF without the tool names the browser, and offers nothing in vain.
    press("row-2", cx);
    until("the tool", &drive, cx, |d| d.unpictured.get("c.pdf/x/preview").is_some_and(|w| w.starts_with("The browser can show this PDF.") && w.contains("poppler\u{2011}utils")));
    cx.run_until_parked();
    assert!(spots("make-previews", cx).is_empty());
}

#[gpui::test]
fn a_kit_that_another_device_overtook_is_forgotten(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "recovery-key" => Ok(json!({"step": "replaced", "covered": 1, "outstanding": 0})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-settings", cx);
    until("the step", &drive, cx, |d| d.recovery["step"] == "replaced");
    press("cancel-kit", cx);
    until("the end", &drive, cx, |_| asks(&fake, "recovery-key-cancel").len() == 1);
}

#[gpui::test]
fn a_removed_computer_says_so(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "status" => Ok(json!({"vault": "v", "locked": false, "online": false, "denied": true, "head": 1, "account": {"signedIn": true}})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the files", &drive, cx, |d| d.list.rows.len() == 3);
    press("denied", cx);
    drive.read_with(cx, |d, _| assert!(matches!(d.dialogs.open().unwrap().modal, Modal::Leave { to: None })));
}

/// A daemon without a vault that restores from a kit: a step for each
/// request, as the real one does.
fn restorer(vault: bool) -> impl Fn(&Value) -> Reply + Send + Sync {
    let now = std::sync::Mutex::new(json!({"state": "", "import": ""}));
    move |r| {
        let mut s = now.lock().unwrap();
        let holds = json!({"vault": "abcdef0123456789", "revision": 9, "at": 1, "freshness": "latest visible verified revision 9", "folders": 2, "files": 3, "versions": 5, "bytes": 5000, "trashLeft": 1});
        match text(r, "op") {
            "restore-recovered" if text(r, "passphrase") != "of the kit" => return Err("the kit is protected; give its passphrase".into()),
            "restore-recovered" => {
                *s = json!({"state": "needsBranch", "import": "", "kit": r["kit"], "sources": r["sources"]});
            }
            "restore-resume" if r["check"] == true => {
                s["state"] = json!("checked");
                for k in ["destination", "currentOnly", "includeTrash"] {
                    if !r[k].is_null() {
                        s[k] = r[k].clone();
                    }
                }
                s["free"] = if text(&s, "destination") == "/full" { json!(100) } else { json!(900_000) };
            }
            "restore-resume" => {
                s["state"] = json!("incomplete");
                s["done"] = json!(true);
            }
            "restore-cancel" => s["state"] = json!("canceled"),
            "import-recovered" => s["import"] = json!("checked"),
            "import-resume" => s["import"] = json!("complete"),
            "restore-status" if text(&s, "state").is_empty() => return Err("nothing was restored on this computer".into()),
            "restore-status" => {
                let mut v = s.clone();
                let ended = v["done"] == true;
                let from = r["from"].as_u64().unwrap_or(0) as usize;
                let names: Vec<String> = if ended { (0..450).map(|n| format!("/Lost/{n}.txt")).collect() } else { Vec::new() };
                for (k, x) in [
                    ("holds", holds), ("files", json!(5)), ("bytes", json!(5000)), ("filesDone", json!(if ended { 4 } else { 0 })), ("bytesDone", json!(if ended { 4000 } else { 0 })),
                    ("branches", json!([{"branch": "aaaabbbbccccdddd", "revision": 9, "at": 5, "from": 7}, {"branch": "eeeeffff00001111", "revision": 8, "at": 6, "from": 7}])),
                    ("problems", if ended && from == 0 { json!([{"outcome": "missingObjects", "code": 20, "reason": "an object of /Lost/0.txt is in no source"}]) } else { json!([]) }),
                    ("problemCount", json!(usize::from(ended))), ("notRestoredCount", json!(names.len())),
                    ("notRestored", json!(names.iter().skip(from).take(200).collect::<Vec<_>>())),
                ] {
                    v[k] = x;
                }
                return Ok(v);
            }
            "import-status" if text(&s, "import").is_empty() => return Err("nothing was imported on this computer".into()),
            "import-status" => return Ok(json!({"state": s["import"], "holds": holds, "versions": 5, "versionsDone": 3, "bytes": 5000, "bytesDone": 3000, "problemCount": 2, "problems": [
                {"path": "/old.txt", "revision": 2, "current": false, "reason": "an object is missing"},
                {"path": "/now.txt", "revision": 4, "current": true, "reason": "an object is damaged; an earlier state is the current one"}]})),
            "status" if !vault => return Ok(json!({"vault": null, "account": {}, "restore": s["state"].as_str().filter(|x| !x.is_empty()), "import": s["import"].as_str().filter(|x| !x.is_empty())})),
            _ => return super::tests::vault(r),
        }
        Ok(json!({}))
    }
}

#[gpui::test]
fn files_come_back_from_a_kit_without_a_vault(cx: &mut TestAppContext) {
    let fake = Fake::start(restorer(false));
    let (drive, cx) = fake.open(cx);
    cx.simulate_resize(size(px(1100.), px(3000.)));
    until("the first page", &drive, cx, |d| d.phase == Phase::NoVault);
    press("old", cx);
    // The kit has the keyboard, and Enter leads through the questions.
    cx.simulate_input("/safe/kit.txt");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("/mnt/copy");
    cx.simulate_keystrokes("enter");
    until("the question", &drive, cx, |_| fake.count(|r| r["op"] == "restore-recovered") == 1);
    let asked = asks(&fake, "restore-recovered");
    assert_eq!((&asked[0]["check"], &asked[0]["sources"]), (&json!(true), &json!([{"source": "/mnt/copy"}])));
    until("the words", &drive, cx, |_| map::all().iter().any(|s| s.id == "old-error"));
    assert!(spot("old-error", cx).label.contains("passphrase"));
    press("Passphrase of the kit", cx);
    cx.simulate_input("of the kit");
    cx.simulate_keystrokes("enter");
    // The history splits: the person picks the end, and only looks at it.
    until("the ends", &drive, cx, |_| map::all().iter().any(|s| s.id == "branch-1"));
    press("branch-1", cx);
    until("the look", &drive, cx, |_| map::all().iter().any(|s| s.id == "restore-here"));
    let look = asks(&fake, "restore-resume").remove(0);
    assert_eq!((&look["branch"], &look["check"]), (&json!("eeeeffff00001111"), &json!(true)));
    // A folder without the room is said before anything is written.
    press("Folder to restore into", cx);
    cx.simulate_input("/full");
    assert_eq!(spot("restore-here", cx).label, "Look at this folder");
    cx.simulate_keystrokes("enter");
    until("the room", &drive, cx, |_| map::all().iter().any(|s| s.id == "old-free"));
    assert!(spot("old-free", cx).label.contains("Choose another disk"));
    assert!(!spots("restore-anyway", cx).is_empty());
    press("restore-here", cx);
    pause(cx, 300);
    assert!(asks(&fake, "restore-resume").iter().all(|r| r["check"] == true));
    press("Folder to restore into", cx);
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("/new");
    cx.simulate_keystrokes("enter");
    until("the other folder", &drive, cx, |_| map::all().iter().any(|s| s.label == "Restore here") && map::all().iter().any(|s| s.id == "old-free" && !s.label.contains("another")));
    press("old-versions", cx);
    until("the choice", &drive, cx, |_| asks(&fake, "restore-resume").last().is_some_and(|r| r["currentOnly"] == true));
    pause(cx, 500);
    press("restore-here", cx);
    until("the end", &drive, cx, |_| map::all().iter().any(|s| s.label == "Not everything was restored"));
    // What is missing has its name, all of it can be copied, and what was
    // written is said too.
    assert_eq!(spot("copy-names-0", cx).label, "/Lost/0.txt");
    press("copy-names", cx);
    assert_eq!(clipboard(cx).lines().count(), 450);
    press("old-back", cx);
    assert!(!spots("sign-in", cx).is_empty());
}

#[gpui::test]
fn an_old_vault_names_first_what_the_new_one_lacks(cx: &mut TestAppContext) {
    let fake = Fake::start(restorer(false));
    let (drive, cx) = fake.open(cx);
    cx.simulate_resize(size(px(1100.), px(3000.)));
    until("the first page", &drive, cx, |d| d.phase == Phase::NoVault);
    press("old", cx);
    for (f, words) in [("Recovery kit", "/kit"), ("Storage of the vault", "/copy")] {
        press(f, cx);
        cx.simulate_input(words);
    }
    press("look", cx);
    until("the question", &drive, cx, |_| map::all().iter().any(|s| s.id == "old-error"));
    press("Passphrase of the kit", cx);
    cx.simulate_input("of the kit");
    press("look", cx);
    until("the ends", &drive, cx, |_| map::all().iter().any(|s| s.id == "branch-0"));
    press("branch-0", cx);
    until("the look", &drive, cx, |_| map::all().iter().any(|s| s.id == "bring"));
    press("bring", cx);
    until("the import", &drive, cx, |_| map::all().iter().any(|s| s.id == "old-go"));
    // The same kit, storage and end; the restore was given up for it.
    let asked = asks(&fake, "import-recovered").remove(0);
    assert_eq!((&asked["check"], &asked["branch"], &asked["passphrase"]), (&json!(true), &json!("aaaabbbbccccdddd"), &json!("of the kit")));
    assert_eq!(asks(&fake, "restore-cancel").len(), 1);
    press("old-go", cx);
    until("the end", &drive, cx, |_| map::all().iter().any(|s| s.label == "The old vault is here, but not all of it"));
    let (now, before) = (spot("copy-now-0", cx), spot("copy-before-0", cx));
    assert!(now.label.starts_with("/now.txt") && before.label.starts_with("/old.txt"));
    assert!(now.at.origin.y < before.at.origin.y);
    // The names are there again whenever the page opens.
    press("old-back", cx);
    press("old", cx);
    until("the names again", &drive, cx, |_| map::all().iter().any(|s| s.id == "copy-now-0"));
}

#[gpui::test]
fn a_rule_for_earlier_versions_shows_what_goes_first(cx: &mut TestAppContext) {
    let rule = Arc::new(std::sync::Mutex::new((json!({"keep": "all", "id": null}), false)));
    let held = rule.clone();
    let fake = Fake::start(move |r| {
        let mut held = held.lock().unwrap();
        let answer = |rule: &Value, waits: bool, n: usize| Ok(json!({"rule": rule, "waits": waits, "staysDays": 30, "versions": n, "files": 1, "bytes": 2048, "list": [{"path": "/plan.txt", "bytes": 2048, "versions": vec![1; n]}]}));
        match text(r, "op") {
            "version-limit" if r["keep"].is_null() => answer(&held.0, held.1, 3),
            "version-limit" => answer(&json!({"keep": r["keep"], "n": r["n"], "id": null}), false, 2),
            // Another version came between the look and the button.
            "set-version-limit" => {
                *held = (json!({"keep": r["keep"], "n": r["n"], "id": "ab"}), true);
                answer(&held.0, true, 3)
            }
            "confirm-version-limit" => {
                held.1 = false;
                Ok(json!({"purged": 3}))
            }
            _ => vault(r),
        }
    });
    let (drive, cx) = fake.open(cx);
    cx.simulate_resize(size(px(1100.), px(1600.)));
    opened(&drive, cx);
    press("nav-settings", cx);
    until("the rule", &drive, cx, |d| !d.limit.is_null());
    press("version-limit", cx);
    until("the dialog", &drive, cx, |d| d.dialogs.is_open());
    press("keep-last", cx);
    cx.simulate_input("0");
    cx.simulate_keystrokes("enter");
    drive.read_with(cx, |d, _| assert!(error(d).contains("number")));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("5");
    cx.simulate_keystrokes("enter");
    until("the list", &drive, cx, |_| map::all().iter().any(|s| s.id == "gone-0"));
    assert!(spot("gone-0", cx).label.starts_with("/plan.txt: 2 versions"));
    // The field that had the keyboard is gone; the dialog has it now.
    cx.update(|window, cx| _ = window.simulate_next_frame(cx));
    drive.update_in(cx, |d, window, _| assert!(d.dialog_focus.is_focused(window)));
    // So far nothing changed, and Enter deletes nothing.
    cx.simulate_keystrokes("enter");
    assert!(asks(&fake, "set-version-limit").is_empty());
    assert_eq!(spot("modal-ok", cx).label, "Delete 2 versions forever");
    press("modal-ok", cx);
    until("the new list", &drive, cx, |d| error(d).contains("changed meanwhile"));
    assert!(asks(&fake, "confirm-version-limit").is_empty());
    assert_eq!(spot("modal-ok", cx).label, "Delete 3 versions forever");
    // Left alone, the rule waits, and the page of the storage says so.
    cx.simulate_keystrokes("escape");
    press("nav-storage", cx);
    until("the notice", &drive, cx, |_| map::all().iter().any(|s| s.id == "limit-waits"));
    press("limit-waits", cx);
    until("the list again", &drive, cx, |d| d.dialogs.is_open());
    press("modal-ok", cx);
    until("the end", &drive, cx, |d| !d.dialogs.is_open());
    assert_eq!(asks(&fake, "confirm-version-limit")[0]["id"], "ab");
    until("no notice", &drive, cx, |_| map::all().iter().all(|s| s.id != "limit-waits"));
}

#[gpui::test]
fn an_imported_version_has_its_first_time(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "view") {
        "versions" => Ok(json!({"versions": [{"version": "a", "revision": 7, "at": 2_000_000_000, "current": true, "device": "Desk", "size": 5, "imported": {"at": 1_000_000_000, "revision": 3}}]})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    drive.update(cx, |d, cx| d.show_versions(&file("a.txt"), cx));
    until("the versions", &drive, cx, |d| d.dialogs.is_open());
    let label = spot("version-row-0", cx).label;
    assert!(label.contains("2001") && label.contains("Imported, revision 3 there and 7 here"), "{label}");
}

#[gpui::test]
fn a_lock_names_the_transfers_that_will_wait(cx: &mut TestAppContext) {
    let moving = Arc::new(std::sync::atomic::AtomicUsize::new(7));
    let now = moving.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "jobs" => Ok(json!({"jobs": (0..now.load(Ordering::SeqCst)).map(|n| json!({"job": n, "kind": "upload", "name": format!("film {n}.mov"), "state": if n == 6 { "complete" } else { "transferring" }})).collect::<Vec<_>>()})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    until("the transfers", &drive, cx, |d| d.jobs.len() == 7);
    press("nav-lock", cx);
    // Six go on and one is complete: five have their names, one is counted.
    assert_eq!(spot("stops-0", cx).label, "film 5.mov");
    assert!(spots("stops-5", cx).is_empty());
    drive.read_with(cx, |d, _| assert_eq!(d.unfinished().len(), 6));
    press("modal-cancel", cx);
    drive.read_with(cx, |d, _| assert!(d.phase == Phase::Open));
    assert!(asks(&fake, "lock").is_empty());
    // The shortcut twice locks without a look at the question.
    cx.simulate_keystrokes("ctrl-l");
    cx.simulate_keystrokes("ctrl-l");
    drive.read_with(cx, |d, _| assert!(d.phase == Phase::Locked && !d.dialogs.is_open()));
    until("the lock", &drive, cx, |_| asks(&fake, "lock").len() == 1);
}

#[gpui::test]
fn the_cached_previews_go_with_one_button(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    cx.simulate_resize(size(px(1100.), px(1600.)));
    opened(&drive, cx);
    drive.update(cx, |d, _| {
        let image = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![0; 2048]));
        d.pictures.want(pictures::Job { id: "p".into(), path: String::new(), role: "thumbnail" }, Instant::now());
        d.pictures.next();
        d.pictures.answer("p", Some(image), Instant::now());
    });
    press("nav-settings", cx);
    press("clear-previews", cx);
    drive.read_with(cx, |d, _| assert_eq!(d.pictures.held().count(), 0));
    // Without any there is nothing to press, and no word of a witness.
    assert!(map::all().iter().all(|s| !s.label.to_lowercase().contains("witness")));
}

#[test]
fn the_guide_names_the_way_back_as_the_window_does() {
    assert!(include_str!("../../../docs/GUIDE.md").contains(&format!("**{}**", old::LOST)));
}

#[gpui::test]
fn a_conflict_has_a_mark_until_it_has_another_name(cx: &mut TestAppContext) {
    const BESIDE: &str = "report (conflict from desk 2026-12-24).txt";
    let name = Arc::new(std::sync::Mutex::new(BESIDE.to_string()));
    let now = name.clone();
    let mut done = job(1, "report.txt", "upload", "complete");
    done["conflict"] = json!(BESIDE);
    let answer = with_jobs(Arc::new(std::sync::Mutex::new(vec![done])));
    let fake = Fake::start(move |r| match text(r, "view") {
        "folder" => {
            let name = now.lock().unwrap().clone();
            let mut beside = file("c");
            beside["conflict"] = json!(name == BESIDE);
            beside["name"] = json!(name);
            Ok(json!({"id": "top", "path": [], "entries": [{"id": "dir", "name": "dir", "kind": "folder"}, beside, file("report.txt")]}))
        }
        "renameItem" => {
            *now.lock().unwrap() = text(&r["params"], "name").into();
            Ok(json!({}))
        }
        _ => answer(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the files", &drive, cx, |d| d.list.rows.len() == 3 && d.can_write() && !d.jobs.is_empty());
    assert!(!spots("conflict-1", cx).is_empty() && spots("conflict-2", cx).is_empty());
    assert!(spot("row-1", cx).label.ends_with("Conflict: two devices changed this file, and both are kept"));
    assert!(!spot("row-2", cx).label.contains("Conflict"));
    press("view", cx);
    assert!(!spots("conflict-1", cx).is_empty(), "the grid has it too");
    press("view", cx);
    // The transfer says where the file went.
    press("nav-transfers", cx);
    assert_eq!(spot("note-1", cx).label, format!("Another device changed this file meanwhile, so both are kept. This one is {BESIDE}"));
    press("root", cx);
    until("the files again", &drive, cx, |d| d.list.rows.len() == 3);
    press("row-1", cx);
    cx.simulate_keystrokes("f2 ctrl-a");
    cx.simulate_input("mine.txt");
    cx.simulate_keystrokes("enter");
    until("the new name", &drive, cx, |d| rows(d) == ["dir", "mine.txt", "report.txt"] && d.list.rows[1]["conflict"] == false);
    assert!(spots("conflict-1", cx).is_empty());
}

#[gpui::test]
fn recovery_is_ready_only_without_the_service(cx: &mut TestAppContext) {
    fn note(read: &str) -> &'static str {
        if read == "independent" { "Recovery is ready: the kit alone restored a test file from the storage." } else { "The kit opens this vault. Storage was not read independently yet." }
    }
    let read = Arc::new(std::sync::Mutex::new("service"));
    let now = read.clone();
    let fake = Fake::start(move |r| {
        let read = *now.lock().unwrap();
        if text(r, "op") == "test-kit" {
            return Ok(json!({"recovery": "recovery-ready", "recoveryRead": read, "note": note(read)}));
        }
        let mut v = vault(r)?;
        if text(r, "view") == "vault" {
            v["recoveryRead"] = json!(read);
            v["recoveryNote"] = json!(note(read));
        }
        Ok(v)
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-settings", cx);
    assert!(!spots("The kit was opened and works", cx).is_empty() && spots("Recovery is ready", cx).is_empty());
    for (read_by, title) in [("service", "The kit was opened and works"), ("independent", "Recovery is ready")] {
        *read.lock().unwrap() = read_by;
        // The button may still be busy with the kit of the round before.
        for _ in 0..200 {
            press("test-kit", cx);
            if cx.did_prompt_for_paths() {
                break;
            }
            pause(cx, 20);
        }
        cx.simulate_path_prompt_response(|_| Some(vec!["/tmp/kit.txt".into()]));
        until("the words of the daemon", &drive, cx, |d| d.toast() == note(read_by) && d.vault["recoveryRead"] == read_by);
        assert!(!spots(title, cx).is_empty(), "{title}");
    }
    assert!(spots("kit-path", cx).is_empty());
    // Without a read path it leads to the page that adds one.
    *read.lock().unwrap() = "service";
    drive.update(cx, |d, cx| d.load(cx));
    until("the weaker fact", &drive, cx, |d| d.vault["recoveryRead"] == "service");
    press("kit-path", cx);
    drive.read_with(cx, |d, _| assert!(d.view == View::Storage));
}

#[gpui::test]
fn a_recovery_drill_says_what_it_proved_and_why_it_failed(cx: &mut TestAppContext) {
    let drill = Arc::new(std::sync::Mutex::new(json!({"running": false, "last": null})));
    let now = drill.clone();
    let fake = Fake::start(move |r| match (text(r, "op"), text(r, "passphrase")) {
        ("access-list", _) => Ok(json!({"paths": [{"name": "home", "source": "/a"}, {"name": "copy", "source": "/b"}]})),
        ("drill", "") => Err("the kit is protected; give its passphrase".into()),
        ("drill", _) => {
            *now.lock().unwrap() = json!({"running": true, "bytes": 4096, "bytesDone": 1024, "last": null});
            Ok(json!({"running": true}))
        }
        ("drill-stop", _) => {
            now.lock().unwrap()["running"] = json!(false);
            Ok(json!({"stopped": true}))
        }
        ("status", _) => {
            let mut s = vault(r)?;
            s["drill"] = now.lock().unwrap().clone();
            Ok(s)
        }
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    until("the read paths", &drive, cx, |d| d.access.len() == 2);
    press("nav-settings", cx);
    // The second read path, and a kit with a passphrase.
    press("drill-1", cx);
    cx.simulate_path_prompt_response(|_| Some(vec!["/tmp/kit.txt".into()]));
    until("the question", &drive, cx, |d| d.dialogs.is_open());
    cx.simulate_input("of the kit");
    cx.simulate_keystrokes("enter");
    until("the drill", &drive, cx, |d| !d.dialogs.is_open() && d.status["drill"]["running"] == true);
    let asked = asks(&fake, "drill");
    assert_eq!((&asked[1]["name"], &asked[1]["kit"]), (&json!("copy"), &json!("/tmp/kit.txt")));
    assert!(!spots("A recovery drill runs", cx).is_empty());
    press("drill-stop", cx);
    until("the stop", &drive, cx, |d| d.status["drill"]["running"] == false);
    for (passed, title) in [(false, "The last recovery drill failed"), (true, "The last recovery drill passed")] {
        *drill.lock().unwrap() = json!({"running": false, "last": {"at": 5, "passed": passed, "path": "copy", "files": 6, "vaultFiles": 40, "bytes": 9, "rootHead": 3, "head": 3, "problems": ["wrong key: the kit is old"]}});
        until("the result", &drive, cx, |d| d.status["drill"]["last"]["passed"] == passed);
        assert!(!spots(title, cx).is_empty(), "{title}");
    }
}

#[gpui::test]
fn the_screen_locks_the_vault_when_asked_and_says_when_it_cannot(cx: &mut TestAppContext) {
    let lock = Arc::new(std::sync::Mutex::new(json!({"on": false, "state": null})));
    let now = lock.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "screen-lock" => {
            *now.lock().unwrap() = json!({"on": r["on"], "state": "open"});
            Ok(json!({"screenLock": r["on"]}))
        }
        "status" => {
            let mut s = vault(r)?;
            s["screenLock"] = now.lock().unwrap().clone();
            Ok(s)
        }
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-settings", cx);
    press("screen-lock", cx);
    until("the option", &drive, cx, |d| d.status["screenLock"]["on"] == true);
    assert_eq!(asks(&fake, "screen-lock")[0]["on"], true);
    let warned = |cx: &mut VisualTestContext| !spots("The vault does not lock with the screen now", cx).is_empty();
    assert!(!warned(cx));
    lock.lock().unwrap()["state"] = json!("none");
    until("the loss", &drive, cx, |d| d.status["screenLock"]["state"] == "none");
    assert!(warned(cx));
    press("screen-lock", cx);
    until("the option", &drive, cx, |d| d.status["screenLock"]["on"] == false);
}

#[gpui::test]
fn an_older_vault_asks_for_its_deployment(cx: &mut TestAppContext) {
    let set = Arc::new(AtomicU32::new(0));
    let now = set.clone();
    let fake = Fake::start(move |r| {
        let chosen = now.load(Ordering::SeqCst) == 1;
        let mut v = offer();
        match text(r, "op") {
            "set-profile" => now.store(1, Ordering::SeqCst),
            "profile" if chosen => {}
            "profile" => {
                v["waits"] = json!(true);
                return Ok(v);
            }
            _ => return vault(r),
        }
        v["profile"] = json!("localEncryptedStore");
        v["title"] = json!("The disk of the server");
        Ok(v)
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-settings", cx);
    until("the question", &drive, cx, |d| d.deployment.now["waits"] == true);
    assert!(!spots("Choose how this vault is deployed", cx).is_empty());
    press("deployment", cx);
    // Without consent nothing is saved.
    press("save-deployment", cx);
    assert!(asks(&fake, "set-profile").is_empty());
    press("agree", cx);
    press("save-deployment", cx);
    until("the choice", &drive, cx, |d| d.deployment.now["profile"] == "localEncryptedStore");
    assert_eq!((&asks(&fake, "set-profile")[0]["profile"], &asks(&fake, "set-profile")[0]["agree"]), (&json!("localEncryptedStore"), &json!(true)));
    assert!(spots("Choose how this vault is deployed", cx).is_empty());
}

#[gpui::test]
fn joining_says_once_what_nobody_could_check(cx: &mut TestAppContext) {
    let joined = Arc::new(AtomicU32::new(0));
    let (now, seen) = (joined.clone(), AtomicU32::new(0));
    let fake = Fake::start(move |r| match (text(r, "op"), now.load(Ordering::SeqCst)) {
        ("status", 0) => Ok(json!({"vault": null, "pairingCode": "ABCD", "pairingExpiresAt": 4_000_000_000_u64})),
        ("pair-status", _) => {
            now.store(1, Ordering::SeqCst);
            Ok(json!({"state": "paired", "keyringProblem": null, "head": 41, "firstSight": "This device sees the vault for the first time."}))
        }
        // The keys are there, and the vault opens a moment later.
        ("status", 1) => {
            seen.fetch_add(1, Ordering::SeqCst);
            if seen.load(Ordering::SeqCst) > 1 {
                now.store(2, Ordering::SeqCst);
            }
            Ok(json!({"vault": "v", "locked": true}))
        }
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the words", &drive, cx, |d| d.dialogs.is_open());
    opened(&drive, cx);
    drive.read_with(cx, |d, _| {
        let Some(Modal::Note { lines, .. }) = d.dialogs.open().map(|o| &o.modal) else { panic!("another dialog") };
        assert_eq!(lines[0], "This device sees the vault for the first time.");
        assert!(lines[1].contains("revision 41") && lines.len() == 2, "{lines:?}");
    });
    // The keyboard is in the dialog and then in the files.
    drive.update_in(cx, |d, window, cx| assert!(d.dialog_focus.contains_focused(window, cx)));
    cx.simulate_keystrokes("escape");
    drive.update_in(cx, |d, window, _| assert!(!d.dialogs.is_open() && d.list_focus.is_focused(window)));
    pause(cx, 2500);
    drive.read_with(cx, |d, _| assert!(!d.dialogs.is_open()));
    assert_eq!(asks(&fake, "pair-status").len(), 1);
}

/// Canceled and asked again at once: the wait of before takes nothing away.
#[gpui::test]
fn joining_again_at_once_says_it_too(cx: &mut TestAppContext) {
    let asked = Arc::new(AtomicU32::new(0));
    let now = asked.clone();
    let fake = Fake::start(move |r| match (text(r, "op"), now.load(Ordering::SeqCst)) {
        ("status", 0) => Ok(json!({"vault": null, "pairingCode": "ABCD", "pairingExpiresAt": 4_000_000_000_u64})),
        ("pair-status", _) => {
            if now.fetch_add(1, Ordering::SeqCst) > 0 {
                return Err("no pairing is in progress; start one with pair".into());
            }
            std::thread::sleep(Duration::from_millis(700));
            Ok(json!({"state": "paired", "keyringProblem": null, "head": 41, "firstSight": "This device sees the vault for the first time."}))
        }
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the wait", &drive, cx, |d| matches!(d.setup, Setup::Waiting { .. }));
    drive.update(cx, |d, cx| {
        d.leave_setup(cx);
        d.setup = Setup::Waiting { code: "EFGH".into() };
        d.poll_pairing(cx);
    });
    until("the words", &drive, cx, |d| d.dialogs.is_open());
    assert_eq!(asks(&fake, "pair-status").len(), 1);
}

#[gpui::test]
fn an_only_owner_is_told_in_the_settings(cx: &mut TestAppContext) {
    let owners = Arc::new(AtomicU32::new(1));
    let now = owners.clone();
    let fake = Fake::start(move |r| {
        let mut v = vault(r)?;
        if text(r, "view") == "vault" {
            v["ownerDevices"] = json!(now.load(Ordering::SeqCst));
        }
        Ok(v)
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    const TITLE: &str = "Only this computer has full access";
    assert!(spots(TITLE, cx).is_empty(), "no banner over the files");
    press("nav-settings", cx);
    assert!(!spots(TITLE, cx).is_empty());
    press("second-owner", cx);
    until("the devices", &drive, cx, |d| d.view == View::Devices && d.unread.is_none());
    assert!(!spots(TITLE, cx).is_empty());
    owners.store(2, Ordering::SeqCst);
    drive.update(cx, |d, cx| d.load(cx));
    until("the second owner", &drive, cx, |d| !d.one_owner());
    assert!(spots(TITLE, cx).is_empty());
    press("nav-settings", cx);
    assert!(spots(TITLE, cx).is_empty());
}

#[gpui::test]
fn an_app_that_is_too_old_says_only_that(cx: &mut TestAppContext) {
    let old = Arc::new(AtomicU32::new(1));
    let now = old.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "status" if now.load(Ordering::SeqCst) == 1 => Ok(json!({"vault": "v", "locked": false, "online": false, "head": null, "securityWarning": null,
            "updateNeeded": "this vault was changed by a newer version; update this app to open it"})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the state", &drive, cx, |d| d.outdated());
    assert!(!spots("Update this app", cx).is_empty());
    assert!(spots("nav-settings", cx).is_empty() && spots("sign-in-again", cx).is_empty() && spots("read-again", cx).is_empty());
    press("look-again", cx);
    until("the question", &drive, cx, |d| !d.runs("look-again") && !asks(&fake, "refresh").is_empty());
    assert!(asks(&fake, "history").is_empty(), "there is nothing to decide");
    old.store(0, Ordering::SeqCst);
    opened(&drive, cx);
    assert!(spots("Update this app", cx).is_empty());
}

#[gpui::test]
fn a_device_with_another_version_is_not_approved(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "pairings" => Ok(json!({"pairings": [
            {"request": "r1", "device": "d1", "platform": "linux", "capabilities": "read", "expiresAt": 4_000_000_000_u64, "outdated": true},
            {"request": "r2", "device": "d2", "platform": "linux", "capabilities": "read", "expiresAt": 4_000_000_000_u64, "outdated": false},
            {"request": "r3", "device": "d3", "platform": "linux", "capabilities": "read", "expiresAt": 4_000_000_000_u64, "outdated": true, "newer": true}]})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-devices", cx);
    until("the requests", &drive, cx, |d| d.pairings.len() == 3 && d.unread.is_none());
    assert!(spots("approve-0", cx).is_empty() && !spots("approve-1", cx).is_empty() && spots("approve-2", cx).is_empty());
    // Each says which of the two apps is the old one.
    assert!(spot("asks-0", cx).label.starts_with("The app on that device needs an update"));
    assert!(spot("asks-2", cx).label.contains("Update this app"));
    press("reject-0", cx);
    until("the rejection", &drive, cx, |_| asks(&fake, "reject").len() == 1);
    assert_eq!(asks(&fake, "reject")[0]["request"], "r1");
}

#[gpui::test]
fn what_cannot_go_back_asks_where_to(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "view") {
        "trashList" => Ok(json!({"size": 7000, "items": [{"id": "x", "name": "x.txt", "kind": "file", "from": "/Gone", "at": 1, "trashed": 11, "size": 3000, "daysLeft": 9}, {"id": "z", "name": "z.txt", "kind": "file", "from": "/Gone", "at": 1, "trashed": 12, "size": 3000, "daysLeft": 9}]})),
        "untrashItem" if r["params"]["folder"].is_null() => Err("folder gone: the folder that held x.txt is gone".into()),
        "untrashItem" if r["params"]["keepBoth"] != true => Err("name collision: x.txt is in that folder already".into()),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-trash", cx);
    until("the trash", &drive, cx, |d| d.trash.len() == 2);
    press("restore-0", cx);
    until("the question", &drive, cx, |d| d.dialogs.is_open());
    assert_eq!(spot("modal-ok", cx).label, "Restore to the top of the vault");
    press("modal-ok", cx);
    // The name is taken there: the chosen folder stays chosen.
    until("the next question", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::Back { gone: false, .. })));
    press("modal-ok", cx);
    until("the return", &drive, cx, |d| !d.dialogs.is_open());
    assert_eq!(views(&fake, "untrashItem"), [json!({"id": "x"}), json!({"id": "x", "folder": "top"}), json!({"id": "x", "folder": "top", "keepBoth": true})]);
    // The same for several.
    until("the page", &drive, cx, |d| d.trash.len() == 2 && !d.runs("restore-x"));
    press("row-0", cx);
    cx.simulate_keystrokes("ctrl-a");
    press("restore-marked", cx);
    until("the question again", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::Back { gone: true, .. })));
    press("modal-ok", cx);
    until("the end", &drive, cx, |_| views(&fake, "untrashItem").len() == 5);
    assert_eq!(views(&fake, "untrashItem")[4], json!({"ids": ["x", "z"], "folder": "top", "keepBoth": true}));
}

#[gpui::test]
fn the_latest_transfer_shows_in_the_row(cx: &mut TestAppContext) {
    let mut failed = job(3, "a.txt", "download", "failed");
    failed["version"] = json!("va");
    failed["reason"] = json!("full disk");
    let mut old = job(1, "new.jpg", "upload", "failed");
    old["reason"] = json!("denied permission");
    let jobs = Arc::new(std::sync::Mutex::new(vec![failed, old]));
    let with = with_jobs(jobs.clone());
    let fake = Fake::start(move |r| match text(r, "view") {
        "folder" => {
            let mut a = file("a.txt");
            a["version"] = json!("va");
            a["versions"] = json!(3);
            Ok(json!({"id": "top", "path": [], "entries": [a, file("b.txt")]}))
        }
        _ => with(r),
    });
    let (drive, cx) = fake.open(cx);
    cx.simulate_resize(size(px(1180.), px(760.)));
    until("the rows", &drive, cx, |d| rows(d) == ["new.jpg", "a.txt", "b.txt"] && !d.jobs.is_empty());
    assert_eq!(spot("moving-1", cx).label, "Failed: full disk");
    assert!(spot("row-1", cx).label.contains("Failed: full disk"));
    assert!(spot("row-0", cx).label.contains("denied permission"), "{}", spot("row-0", cx).label);
    assert!(spots("moving-2", cx).is_empty());
    // The panel says it too, with the count of versions.
    press("row-1", cx);
    assert_eq!(spot("side-transfer", cx).label, "Failed: full disk");
    assert_eq!(spot("versions", cx).label, "3 versions");
    // Later ones that ended well replace both failures.
    let mut done = job(4, "a.txt", "download", "complete");
    done["version"] = json!("va");
    jobs.lock().unwrap().extend([done, job(5, "new.jpg", "upload", "complete")]);
    until("the next jobs", &drive, cx, |d| d.jobs.len() == 4);
    assert!(spots("moving-1", cx).is_empty() && spots("side-transfer", cx).is_empty());
    cx.simulate_mouse_move(gpui::point(px(1.), px(1.)), None, Modifiers::default());
    until("no old failure", &drive, cx, |d| rows(d) == ["a.txt", "b.txt"]);
}

#[gpui::test]
fn a_stopped_transfer_offers_what_helps(cx: &mut TestAppContext) {
    let because = |mut j: Value, why: &str| {
        j["reason"] = json!(why);
        j
    };
    let mut late = job(4, "d.jpg", "upload", "paused");
    late["expiresAt"] = json!(2_000_000_000);
    late["incident"] = json!("the service lost a part");
    let jobs = Arc::new(std::sync::Mutex::new(vec![
        because(job(1, "a.jpg", "upload", "blocked"), "source changed: its size, times or identity differ"),
        because(job(2, "b.jpg", "download", "blocked"), "full disk: 3 bytes left"),
        job(3, "c.jpg", "download", "waitingForNetwork"),
        late,
        because(job(5, "e", "upload", "blocked"), "name collision: e is a folder"),
    ]));
    let fake = Fake::start(with_jobs(jobs));
    let (drive, cx) = fake.open(cx);
    cx.simulate_resize(size(px(1180.), px(1200.)));
    until("the jobs", &drive, cx, |d| d.can_write() && d.jobs.len() == 5);
    press("nav-transfers", cx);
    press("job-changed-1", cx);
    until("the new job", &drive, cx, |_| asks(&fake, "restart").len() == 1);
    assert_eq!(asks(&fake, "restart")[0]["job"], 1);
    press("job-folder-2", cx);
    cx.simulate_path_prompt_response(|_| Some(vec!["/tmp".into()]));
    until("the other folder", &drive, cx, |_| asks(&fake, "redirect").len() == 1);
    assert_eq!((&asks(&fake, "redirect")[0]["job"], &asks(&fake, "redirect")[0]["to"]), (&json!(2), &json!("/tmp")));
    press("now-3", cx);
    until("another try", &drive, cx, |_| asks(&fake, "resume").len() == 1);
    let note = spot("note-4", cx).label;
    assert!(note.starts_with("Paused. Starts over unless it resumes by ") && note.contains("2033") && note.ends_with(". The service lost a part"), "{note}");
    // A folder takes no version of a file.
    assert!(spots("job-version-5", cx).is_empty() && !spots("job-both-5", cx).is_empty());
}

#[gpui::test]
fn a_computer_without_its_vault_says_who_removed_it(cx: &mut TestAppContext) {
    for signed in [false, true] {
        let fake = Fake::start(move |r| match text(r, "op") {
            "status" => Ok(json!({"vault": null, "removed": true, "account": {"signedIn": signed, "service": "https://drive.example"}})),
            _ => vault(r),
        });
        let (drive, cx) = fake.open(cx);
        until("the setup", &drive, cx, |d| d.phase == Phase::NoVault);
        assert!(spot("removed", cx).label.starts_with("A device with full access removed this computer"));
    }
}

#[gpui::test]
fn the_vault_as_a_folder_begins_and_ends_in_the_settings(cx: &mut TestAppContext) {
    let state = Arc::new(Mutex::new(Value::Null));
    let now = state.clone();
    let fake = Fake::start(move |r| {
        let mut m = now.lock().unwrap();
        match text(r, "op") {
            "mount" if text(r, "dir") == "/full" => return Err("the folder /full is not empty".into()),
            "mount" => *m = json!({"dir": r["dir"], "mounted": true, "staged": 0, "problem": null}),
            "unmount" => *m = Value::Null,
            _ => {
                let mut v = vault(r)?;
                if text(r, "op") == "status" {
                    v["mount"] = m.clone();
                }
                return Ok(v);
            }
        }
        Ok(json!({}))
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    // Tall enough for the whole page.
    cx.simulate_resize(size(px(1180.), px(2400.)));
    press("nav-settings", cx);
    assert!(spots("unmount", cx).is_empty() && spots("show-mount", cx).is_empty());
    press("mount", cx);
    assert!(cx.did_prompt_for_paths());
    // A refusal is said, and nothing seems mounted.
    drive.update(cx, |d, cx| d.mount_at(std::path::Path::new("/full"), cx));
    until("the refusal", &drive, cx, |d| d.toast().contains("not empty"));
    assert!(spots("unmount", cx).is_empty());
    drive.update(cx, |d, cx| d.mount_at(std::path::Path::new("/home/me/Vault"), cx));
    until("the mount", &drive, cx, |d| d.status["mount"]["mounted"] == true);
    assert!(spots("mount", cx).is_empty() && !spots("show-mount", cx).is_empty());
    press("unmount", cx);
    until("the end", &drive, cx, |d| d.status["mount"].is_null());
    assert_eq!(asks(&fake, "unmount").len(), 1);
    assert!(!spots("mount", cx).is_empty());
}

#[gpui::test]
fn a_synchronized_folder_is_added_and_its_question_answered(cx: &mut TestAppContext) {
    let state = Arc::new(Mutex::new(json!([])));
    let now = state.clone();
    let fake = Fake::start(move |r| {
        let mut all = now.lock().unwrap();
        match text(r, "op") {
            "sync-add" if text(r, "dir") == "/bad" => return Err("this folder is in or around the trash".into()),
            "sync-add" => *all = json!([{"sync": "s1", "dir": r["dir"], "folder": r["to"], "state": "asks", "files": 30, "problems": 0,
                "question": {"id": "q1", "in_vault": 20, "here": 0, "names": ["d/a.txt"]}}]),
            "sync-approve" => {
                all[0]["question"] = Value::Null;
                all[0]["state"] = json!("synced");
            }
            "sync-remove" => *all = json!([]),
            _ => {
                let mut v = vault(r)?;
                if text(r, "op") == "status" {
                    v["syncs"] = all.clone();
                }
                return Ok(v);
            }
        }
        Ok(json!({}))
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    // Tall enough for the whole page.
    cx.simulate_resize(size(px(1180.), px(2400.)));
    press("nav-settings", cx);
    press("add-sync", cx);
    let fill = |dir: &str, cx: &mut VisualTestContext| drive.update(cx, |d, cx| {
        d.fields.source.update(cx, |f, cx| f.set(dir, None, cx));
        d.fields.sync_to.update(cx, |f, cx| f.set("/Documents", None, cx));
    });
    fill("/bad", cx);
    press("modal-ok", cx);
    until("the refusal", &drive, cx, |d| error(d).contains("trash"));
    fill("/home/me/Documents", cx);
    press("modal-ok", cx);
    until("the folder", &drive, cx, |d| d.dialogs.open().is_none() && d.status["syncs"][0]["state"] == "asks");
    assert_eq!(asks(&fake, "sync-add")[1]["to"], "/Documents");
    // The answer names the question that was on screen.
    press("sync-approve-0", cx);
    until("the answer", &drive, cx, |d| d.status["syncs"][0]["state"] == "synced");
    assert_eq!(asks(&fake, "sync-approve")[0]["question"], "q1");
    assert!(spots("sync-approve-0", cx).is_empty());
    press("sync-remove-0", cx);
    until("the end", &drive, cx, |d| d.status["syncs"].as_array().is_some_and(|a| a.is_empty()));
}

#[gpui::test]
fn a_place_in_a_video_shows_and_plays_from_there(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match (text(r, "op"), text(r, "view")) {
        ("view", "folder") => {
            let mut all = vault(r)?;
            all["entries"] = json!([
                {"id": "v.mp4", "name": "v.mp4", "kind": "file", "media": "video-poster", "version": "v", "revision": 1, "versions": 1},
                {"id": "w.mp4", "name": "w.mp4", "kind": "file", "media": "video-poster", "version": "w", "revision": 1, "versions": 1},
                {"id": "x.txt", "name": "x.txt", "kind": "file", "version": "x", "revision": 1, "versions": 1},
            ]);
            Ok(all)
        }
        // A PNG of one pixel stands for the sheet; its measures are what counts.
        ("preview-data", _) if r["role"] == "scrub" && r["path"] == "/v.mp4" => Ok(json!({
            "state": "ready", "width": 160, "height": 90, "contentType": "image/png",
            "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
            "sheet": {"stepMs": 20_000, "columns": 2, "pictures": 4, "durationMs": 80_000}})),
        ("preview-data", _) => Ok(json!({"state": "pending", "reason": null})),
        ("convertible", _) => Ok(json!({"convertible": true, "copies": {"720": "none", "360": "ready"}})),
        ("play", _) => Ok(json!({"playing": "copy", "copy": "ready", "width": 1, "height": 1, "size": 1, "url": "http://127.0.0.1:1/t"})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the files", &drive, cx, |d| d.list.rows.len() == 3);
    // As on a system where only another program plays.
    drive.update(cx, |d, _| d.program = "/nowhere/drive".into());
    press("row-0", cx);
    until("the sheet", &drive, cx, |d| !d.sheets.is_empty());
    // Every quality is there before anything plays.
    until("the copies", &drive, cx, |d| d.player.has_copies());
    assert!(spot("quality-original", cx).on && !spot("quality-720", cx).on && spot("quality-360", cx).on);
    let line = spot("video-place", cx).at;
    let at = gpui::point(line.origin.x + line.size.width * 0.751, line.center().y);
    cx.simulate_mouse_move(at, None, Modifiers::default());
    assert_eq!(spot("moment", cx).label, "1:00");
    cx.simulate_click(at, Modifiers::default());
    until("the player", &drive, cx, |_| !asks(&fake, "play").is_empty());
    until("the address", &drive, cx, |d| says(d, "Smaller copy, 1 by 1, 1 B."));
    assert_eq!(cx.opened_url().as_deref(), Some("http://127.0.0.1:1/t#t=60"));
    // Another program cannot play what the server sends, so what has no copy
    // does nothing here.
    press("quality-720", cx);
    press("quality-360", cx);
    until("the low copy", &drive, cx, |_| asks(&fake, "play").iter().any(|r| r["low"] == true));
    assert_eq!(asks(&fake, "play").len(), 2);
    // A video without a sheet has a plain line, and no picture of a place.
    press("row-1", cx);
    until("the other video", &drive, cx, |d| d.list.picked().iter().any(|e| e["id"] == "w.mp4"));
    assert!(drive.read_with(cx, |d, _| d.film(&d.list.rows[1]).is_none()));
    let line = spot("video-place", cx).at.center();
    cx.simulate_mouse_move(line, None, Modifiers::default());
    assert!(spots("moment", cx).is_empty());
    assert!(!spots("play", cx).is_empty() && !spots("quality-720", cx).is_empty());
}

#[gpui::test]
fn a_song_plays_whole_or_from_the_server_after_the_question(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match (text(r, "op"), text(r, "view")) {
        ("view", "folder") => {
            let mut all = vault(r)?;
            all["entries"] = json!([{"id": "s.flac", "name": "s.flac", "kind": "file", "media": null, "version": "s", "revision": 1, "versions": 1}]);
            Ok(all)
        }
        ("play", _) if r["server"] == 0 => Err("gone".into()),
        ("play", _) => Ok(json!({"playing": "original", "copy": "none", "size": 1, "url": "http://127.0.0.1:1/t"})),
        ("convertible", _) => Ok(json!({"convertible": true})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the files", &drive, cx, |d| d.list.rows.len() == 1);
    // Another program plays only the original.
    drive.update(cx, |d, _| d.program = "/nowhere/drive".into());
    press("row-0", cx);
    assert!(!spots("song", cx).is_empty() && !spots("video-place", cx).is_empty() && !spots("full-screen", cx).is_empty());
    assert!(!spots("quality-128", cx).is_empty() && spots("quality-720", cx).is_empty() && spots("video-full", cx).is_empty() && spots("no-picture", cx).is_empty());
    press("play", cx);
    until("the address", &drive, cx, |d| says(d, "Original, 1 B."));
    assert!(asks(&fake, "convertible").iter().all(|a| a["path"].is_null()));
    assert_eq!(cx.opened_url().as_deref(), Some("http://127.0.0.1:1/t"));
}

#[gpui::test]
fn the_server_converts_only_after_the_question(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match (text(r, "op"), text(r, "view")) {
        ("view", "folder") => {
            let mut all = vault(r)?;
            all["entries"] = json!([
                {"id": "v.mp4", "name": "v.mp4", "kind": "file", "media": "video-poster", "version": "v", "revision": 1, "versions": 1},
                {"id": "w.mp4", "name": "w.mp4", "kind": "file", "media": "video-poster", "version": "w", "revision": 1, "versions": 1},
            ]);
            Ok(all)
        }
        ("preview-data", _) => Ok(json!({"state": "pending", "reason": null})),
        ("convertible", _) => Ok(json!({"convertible": true, "copies": {"720": "none", "360": "none"}})),
        ("play", _) if r["server"].is_u64() => Ok(json!({"playing": "server", "url": "http://127.0.0.1:1/t", "width": 640, "height": 360, "seconds": 60, "rate": 25, "sound": false})),
        ("stop-playing", _) => Ok(json!({"stopped": true})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    until("the files", &drive, cx, |d| d.list.rows.len() == 2);
    // Only a computer that plays in the window offers it.
    drive.update(cx, |d, _| d.program = "/usr/bin/true".into());
    if !drive_daemon::reel::ready("/usr/bin/true".as_ref()) {
        return;
    }
    press("row-0", cx);
    until("the file", &drive, cx, |d| d.list.picked().len() == 1);
    drive.update(cx, |d, cx| d.ask_lend("/v.mp4", 360, cx));
    press("modal-cancel", cx);
    assert!(asks(&fake, "play").is_empty());
    drive.update(cx, |d, cx| d.ask_lend("/v.mp4", 360, cx));
    press("modal-ok", cx);
    until("the converter", &drive, cx, |_| asks(&fake, "play").iter().any(|r| r["server"] == 360));
    // Another video ends it, and only it.
    press("row-1", cx);
    until("the end", &drive, cx, |_| asks(&fake, "stop-playing").iter().any(|r| r["url"] == "http://127.0.0.1:1/t"));
}

#[gpui::test]
fn an_owner_orders_a_worker(cx: &mut TestAppContext) {
    let fake = Fake::start(move |r| match text(r, "op") {
        "devices" => Ok(json!({"devices": [
            {"device": "bb", "label": "Desk", "state": "current", "thisDevice": true, "capabilities": "read,contribute,manage"},
            {"device": "cc", "label": "Laptop", "state": "current", "capabilities": "read,contribute,derive"},
            {"device": "dd", "label": "Cellar", "state": "current", "capabilities": "read,derive", "worker": {
                "followed": true, "words": ["Works on copies of videos.", "4 jobs done since it started."],
                "order": {"mode": "run", "kinds": ["previews", "video", "index"], "cores": 2, "memoryMiB": 0, "diskMiB": 0, "hours": "always"},
                "report": {"at": 1, "state": "working"}}}]})),
        "worker-order" => Ok(json!({"order": {"mode": "pause"}})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-settings", cx);
    press("nav-devices", cx);
    until("the devices", &drive, cx, |d| d.devices.len() == 3);
    // Only the device that does nothing else has orders.
    assert_eq!(spots("Pause", cx).len(), 1);
    assert!(spot("worker-words-2", cx).label.contains("Works on copies of videos. 4 jobs done"));
    press("worker-pause-2", cx);
    until("the order", &drive, cx, |_| !asks(&fake, "worker-order").is_empty());
    let first = asks(&fake, "worker-order")[0].clone();
    assert_eq!((&first["device"], &first["change"]), (&json!("dd"), &json!({"mode": "pause"})));
    until("the answer", &drive, cx, |d| !d.runs("worker-dd"));

    press("worker-limits-2", cx);
    press("work-video", cx);
    until("the dialog", &drive, cx, |d| d.dialogs.is_open());
    let hours = drive.read_with(cx, |d, _| d.fields.work_hours.clone());
    hours.update(cx, |f, cx| f.set("22:00-06:00", None, cx));
    press("modal-ok", cx);
    until("the limits", &drive, cx, |d| !d.dialogs.is_open());
    let last = asks(&fake, "worker-order")[1]["change"].clone();
    assert_eq!(last, json!({"kinds": ["previews", "index"], "cores": 2, "memoryMiB": 0, "diskMiB": 0, "hours": "22:00-06:00"}));
}

#[gpui::test]
fn uploads_of_other_devices_show_as_not_saved(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let over = Arc::new(AtomicBool::new(false));
    let ended = over.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "uploading" if ended.load(Ordering::SeqCst) => Ok(json!({"uploading": []})),
        "uploading" => Ok(json!({"uploading": [
            {"upload": "11", "name": "holiday.mov", "size": 5_000_000, "from": "Laptop", "here": false, "provisional": true,
             "contentType": "image/jpeg", "data": "/9j/"},
            {"upload": "22", "name": "mine.mov", "size": 5, "from": "Desk", "here": true, "provisional": true}]})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    until("the upload", &drive, cx, |d| !d.uploading.1.is_empty());
    let label = spot("uploading-0", cx).label;
    assert!(label.contains("holiday.mov. Provisional preview, not saved yet.") && label.contains("from Laptop"), "{label}");
    assert_eq!(drive.read_with(cx, |d, _| d.uploading.1.len()), 1, "its own upload has a line of its own");
    // It is no item of the folder.
    assert!(drive.read_with(cx, |d, _| d.list.rows.iter().all(|e| e["name"] != "holiday.mov")));
    over.store(true, Ordering::SeqCst);
    until("the end of it", &drive, cx, |d| d.uploading.1.is_empty());
    assert!(spots("uploading-0", cx).is_empty());
}
