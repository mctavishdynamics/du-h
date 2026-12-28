//! The dialog and the rows of what the server downloads from the web.

use std::sync::atomic::{AtomicU32, Ordering};

use gpui::TestAppContext;

use super::tests::*;
use super::*;

fn asks(fake: &Fake, op: &str) -> Vec<Value> {
    fake.asked.lock().unwrap().iter().filter(|r| text(r, "op") == op).cloned().collect()
}

fn found() -> Value {
    json!({"look": "l1", "url": "https://files.example/holiday.zip", "site": "files.example", "name": "holiday.zip", "size": 1000, "page": false, "closed": null,
        "zip": {"files": 2, "size": 3000, "name": "holiday", "leftOut": {"names": 1, "links": 0, "encrypted": 0, "twice": 0, "packed": 0}, "leftOutAll": 1, "some": []}})
}

fn row(state: &str) -> Value {
    json!({"id": "f1", "name": "holiday", "url": "https://files.example/holiday.zip", "site": "files.example", "unzip": true, "files": 2, "size": 3000, "bytes": 1500, "state": state,
        "reason": (state == "failed").then_some("The website stopped answering.")})
}

#[gpui::test]
fn a_server_without_a_fetcher_is_not_offered(cx: &mut TestAppContext) {
    let fake = Fake::start(vault);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    until("the question", &drive, cx, |_| !asks(&fake, "fetches").is_empty());
    press("upload", cx);
    assert!(spots("From a link", cx).is_empty());
}

#[gpui::test]
fn a_zip_file_of_the_web_becomes_a_folder(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "fetches" => Ok(json!({"able": true, "fetches": [], "over": []})),
        "fetch-look" if r["url"] == "https://none.example/" => Err("The website has no file at this link.".into()),
        "fetch-look" => Ok(found()),
        "fetch-start" => Ok(json!({"id": "f1"})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    until("the fetcher", &drive, cx, |d| d.links.able);
    press("upload", cx);
    press("From a link", cx);
    cx.simulate_input("https://none.example/");
    cx.simulate_keystrokes("enter");
    until("the reason", &drive, cx, |d| d.dialogs.open().is_some_and(|o| !o.busy && o.error == "The website has no file at this link."));
    drive.update(cx, |d, cx| d.fields.link.update(cx, |f, cx| f.set("https://files.example/holiday.zip", None, cx)));
    press("modal-ok", cx);
    let name = |d: &Drive, cx: &App| d.fields.link_name.read(cx).text();
    until("the look", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::Link { found: Some(_), .. })));
    drive.read_with(cx, |d, cx| assert_eq!(name(d, cx), "holiday"));
    // The name has the keyboard at once.
    cx.simulate_keystrokes("end");
    cx.simulate_input("s");
    drive.read_with(cx, |d, cx| assert_eq!(name(d, cx), "holidays"));
    cx.simulate_keystrokes("backspace");
    // The name of the file goes with the choice, and one that is typed stays.
    press("keep-zip", cx);
    drive.read_with(cx, |d, cx| assert_eq!(name(d, cx), "holiday.zip"));
    press("unzip", cx);
    drive.update(cx, |d, cx| d.fields.link_name.update(cx, |f, cx| f.set("Our holiday", None, cx)));
    press("keep-zip", cx);
    press("unzip", cx);
    drive.read_with(cx, |d, cx| assert_eq!(name(d, cx), "Our holiday"));
    // Another folder; the first time the person thinks better of it.
    for (key, folder) in [("modal-cancel", "top"), ("modal-ok", "dir")] {
        press("link-folder", cx);
        until("the folders", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::Move { .. })));
        drive.update_in(cx, |d, window, cx| window.focus(&d.dialog_focus.clone(), cx));
        cx.simulate_keystrokes("down");
        press(key, cx);
        until("the dialog", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::Link { folder: f, .. }) if f == folder));
    }
    press("modal-ok", cx);
    until("the start", &drive, cx, |d| !d.dialogs.is_open());
    let asked = &asks(&fake, "fetch-start")[0];
    assert_eq!((&asked["look"], &asked["destId"], &asked["name"], &asked["unzip"]), (&json!("l1"), &json!("dir"), &json!("Our holiday"), &json!(true)));
}

#[gpui::test]
fn what_the_server_downloads_shows_among_the_transfers(cx: &mut TestAppContext) {
    let step = Arc::new(AtomicU32::new(0));
    let now = step.clone();
    let fake = Fake::start(move |r| match text(r, "op") {
        "fetches" => Ok(match now.load(Ordering::SeqCst) {
            0 => json!({"able": true, "fetches": [row("fetching")], "over": []}),
            1 => json!({"able": true, "fetches": [row("failed")], "over": []}),
            _ => json!({"able": true, "fetches": [], "over": [{"id": "f1", "how": {"state": "saved", "name": "holiday"}}]}),
        }),
        "fetch-again" => {
            now.store(0, Ordering::SeqCst);
            Ok(json!({"id": "f1"}))
        }
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    until("the row", &drive, cx, |d| d.links.list.len() == 1);
    drive.read_with(cx, |d, _| assert_eq!(d.transfer_words(), "The server gets holiday, 50%"));
    drive.update(cx, |d, cx| d.go(View::Transfers, cx));
    assert_eq!(spot("link-note-0", cx).label, "The server downloads it. From files.example, unzipped into 2 files");
    assert_eq!(spot("link-end-0", cx).label, "Cancel holiday");
    assert!(spots("link-again-0", cx).is_empty());
    step.store(1, Ordering::SeqCst);
    until("the end", &drive, cx, |d| d.links.stuck() == 1);
    assert_eq!(spot("link-note-0", cx).label, "Failed: The website stopped answering.");
    drive.read_with(cx, |d, _| assert_eq!(d.transfer_words(), "1 transfer needs you"));
    press("link-again-0", cx);
    until("another start", &drive, cx, |d| d.links.stuck() == 0);
    assert_eq!(asks(&fake, "fetch-again")[0]["id"], "f1");
    step.store(2, Ordering::SeqCst);
    until("the file", &drive, cx, |d| d.toast() == "holiday is in the vault.");
    // One that is taken off the list goes at once.
    step.store(0, Ordering::SeqCst);
    until("the row", &drive, cx, |d| d.links.list.len() == 1);
    step.store(3, Ordering::SeqCst);
    press("link-end-0", cx);
    until("the empty page", &drive, cx, |d| d.links.list.is_empty());
    assert_eq!(asks(&fake, "fetch-end")[0]["id"], "f1");
}

#[gpui::test]
fn a_zip_file_of_the_vault_is_unzipped_after_a_yes(cx: &mut TestAppContext) {
    let fake = Fake::start(|r| match text(r, "op") {
        "fetches" => Ok(json!({"able": true, "unzips": true, "fetches": [], "over": []})),
        "unzip-look" => {
            let mut v = found();
            (v["url"], v["site"]) = (json!(""), json!(""));
            Ok(v)
        }
        "fetch-start" => Ok(json!({"id": "f1"})),
        _ => vault(r),
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    until("the fetcher", &drive, cx, |d| d.links.unzips);
    drive.read_with(cx, |d, _| {
        assert!(d.can_unzip(&json!({"kind": "file", "id": "z", "name": "Old.ZIP"})));
        assert!(!d.can_unzip(&json!({"kind": "file", "id": "z", "name": "zip.txt"})));
        assert!(!d.can_unzip(&json!({"kind": "folder", "id": "z", "name": "a.zip"})));
    });
    drive.update(cx, |d, cx| d.ask_unzip(&json!({"kind": "file", "id": "z", "name": "holiday.zip", "parent": "dir"}), cx));
    cx.run_until_parked();
    // Nothing is lent before the person agrees.
    assert!(asks(&fake, "unzip-look").is_empty());
    press("modal-ok", cx);
    until("the look", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::Link { found: Some(_), .. })));
    assert_eq!(asks(&fake, "unzip-look")[0]["id"], "z");
    assert!(spots("keep-zip", cx).is_empty());
    press("modal-ok", cx);
    until("the start", &drive, cx, |d| !d.dialogs.is_open());
    let asked = &asks(&fake, "fetch-start")[0];
    assert_eq!((&asked["look"], &asked["destId"], &asked["name"], &asked["unzip"]), (&json!("l1"), &json!("dir"), &json!("holiday"), &json!(true)));
}
