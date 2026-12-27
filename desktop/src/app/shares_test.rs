//! Shared folders beside the own vault.

use gpui::{TestAppContext, VisualTestContext, size};

use super::tests::{Fake, file, opened, press, rows, spots, until, vault};
use super::*;

const TRIP: &str = "aa01";

type State = Arc<std::sync::Mutex<Value>>;

fn asks(fake: &Fake, op: &str) -> Vec<Value> {
    fake.asked.lock().unwrap().iter().filter(|r| text(r, "op") == op).cloned().collect()
}

fn share(vault: &str, name: &str, role: &str) -> Value {
    json!({"vault": vault, "name": name, "state": "here", "mine": role == "owner", "role": role, "mayChange": role != "read",
        "mayManage": role == "owner", "told": role == "owner", "locked": false, "online": true, "head": 7, "jobs": {}, "kitMissing": false})
}

/// An own vault beside the shared folders of `state`, each with a file
/// `<vault>.txt`. The rest answers `more`.
fn beside(state: State, more: impl Fn(&Value) -> Option<Reply> + Send + Sync + 'static) -> Fake {
    Fake::start(move |r| {
        if let Some(a) = more(r) {
            return a;
        }
        let about = text(r, "vault");
        match (text(r, "op"), text(r, "view")) {
            ("status", _) => Ok(state.lock().unwrap().clone()),
            (_, "vault") if !about.is_empty() => Ok(json!({"vaultId": about, "root": "top", "name": "Trip", "owner": true, "contribute": true, "ownerDevices": 1})),
            (_, "folder") if !about.is_empty() => Ok(json!({"id": "top", "path": [], "entries": [file(&format!("{about}.txt"))]})),
            (_, "folders") if !about.is_empty() => Ok(json!({"folders": [{"id": "top", "name": "", "parent": null}]})),
            _ => vault(r),
        }
    })
}

fn state(shared: Value) -> State {
    Arc::new(std::sync::Mutex::new(json!({"vault": "v", "locked": false, "online": true, "head": 1, "shared": shared, "moves": []})))
}

fn open_trip(drive: &Entity<Drive>, cx: &mut VisualTestContext) {
    press("nav-shared", cx);
    press("row-0", cx);
    until("the shared folder", drive, cx, |d| rows(d) == ["aa01.txt"] && d.can_write());
}

#[gpui::test]
fn a_shared_folder_stands_beside_the_own_files(cx: &mut TestAppContext) {
    let s = state(json!([share(TRIP, "Trip", "contribute")]));
    let fake = beside(s.clone(), |_| None);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("nav-shared", cx);
    assert_eq!(super::tests::spot("row-0", cx).label, "Trip, you can change it");
    let own = fake.asked.lock().unwrap().len();
    open_trip(&drive, cx);
    // From here on every request names the folder, but the state of the
    // computer and what concerns all of it.
    until("the jobs", &drive, cx, |_| asks(&fake, "jobs").last().is_some_and(|r| r["vault"] == TRIP));
    let late: Vec<Value> = fake.asked.lock().unwrap()[own..].iter().filter(|r| r["vault"] != TRIP).map(|r| r["op"].clone()).collect();
    assert!(late.iter().all(|op| ["status", "jobs", "fetches", "restore-status", "import-status"].iter().any(|x| op == x)), "{late:?}");
    // Nothing of the own vault stays on screen, and back again.
    drive.read_with(cx, |d, _| assert!(d.folders.path("dir").is_empty() && d.title() == "Trip" && !d.one_owner()));
    press("own", cx);
    opened(&drive, cx);
    drive.read_with(cx, |d, _| assert!(d.shared.is_none() && d.title() == "Files"));
}

#[gpui::test]
fn the_files_of_this_computer_are_those_of_the_folder_on_screen(cx: &mut TestAppContext) {
    let mut trip = share(TRIP, "Trip", "contribute");
    trip["mount"] = json!({"dir": "/home/me/Trip", "mounted": true, "staged": 0, "problem": null});
    let mut read = share("bb02", "Read", "read");
    read["mount"] = Value::Null;
    let s = state(json!([read, trip]));
    s.lock().unwrap()["mount"] = json!({"dir": "/home/me/Own", "mounted": true, "staged": 0, "problem": null});
    let now = s.clone();
    let fake = beside(s.clone(), move |r| match text(r, "op") {
        "share-told" => {
            now.lock().unwrap()["shared"][1]["told"] = json!(true);
            Some(Ok(json!({})))
        }
        "unmount" => Some(Ok(json!({}))),
        _ => None,
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    cx.simulate_resize(size(px(1180.), px(2400.)));
    press("nav-shared", cx);
    press("row-1", cx);
    until("the shared folder", &drive, cx, |d| rows(d) == ["aa01.txt"]);
    drive.read_with(cx, |d, _| assert_eq!(d.status["mount"]["dir"], "/home/me/Trip"));
    press("nav-settings", cx);
    // First who can read what goes in by itself.
    assert!(spots("unmount", cx).is_empty() && spots("add-sync", cx).is_empty());
    press("told-files", cx);
    until("the buttons", &drive, cx, |d| !d.untold(Some(TRIP)));
    assert_eq!(spots("add-sync", cx).len(), 1);
    press("unmount", cx);
    until("the end", &drive, cx, |_| asks(&fake, "unmount").len() == 1);
    assert_eq!(asks(&fake, "unmount")[0]["vault"], TRIP);
    // Who may only read mounts, and is offered no synchronization.
    press("nav-shared", cx);
    press("row-0", cx);
    until("the other folder", &drive, cx, |d| rows(d) == ["bb02.txt"]);
    press("nav-settings", cx);
    assert_eq!(spots("mount", cx).len(), 1);
    assert!(spots("add-sync", cx).is_empty() && spots("told-files", cx).is_empty());
}

#[gpui::test]
fn the_end_of_an_access_takes_the_folder_off_the_screen(cx: &mut TestAppContext) {
    let s = state(json!([share(TRIP, "Trip", "contribute")]));
    let fake = beside(s.clone(), |_| None);
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    open_trip(&drive, cx);
    s.lock().unwrap()["shared"][0] = json!({"vault": TRIP, "name": "Trip", "state": "removed", "locked": true});
    until("the own files", &drive, cx, |d| d.shared.is_none() && d.list.rows.len() == 3);
    drive.read_with(cx, |d, _| assert!(d.toast().starts_with("You no longer have access to Trip"), "{}", d.toast()));
    // The entry says it too, and goes when the person says so.
    press("nav-shared", cx);
    press("row-0", cx);
    press("forget-share", cx);
    until("the request", &drive, cx, |_| asks(&fake, "share-forget").first().is_some_and(|r| r["vault"] == TRIP));
}

#[gpui::test]
fn a_lock_closes_the_shared_folder_too(cx: &mut TestAppContext) {
    let s = state(json!([share(TRIP, "Trip", "contribute")]));
    let locked = s.clone();
    let fake = beside(s, move |r| (text(r, "op") == "lock").then(|| {
        let mut s = locked.lock().unwrap();
        s["locked"] = json!(true);
        s["shared"][0]["locked"] = json!(true);
        Ok(json!({}))
    }));
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    open_trip(&drive, cx);
    press("nav-lock", cx);
    until("the lock", &drive, cx, |d| d.phase == Phase::Locked && !d.locking);
    drive.read_with(cx, |d, _| assert!(d.list.rows.is_empty() && d.shared.is_none() && d.own_name.is_empty() && d.people.is_empty()));
    // The lock is for the whole computer.
    assert!(asks(&fake, "lock")[0]["vault"].is_null());
}

#[gpui::test]
fn the_first_upload_says_who_can_read_it(cx: &mut TestAppContext) {
    let s = state(json!([share(TRIP, "Trip", "contribute")]));
    let fake = beside(s, |_| None);
    let source = fake.paths.state.join("new.txt");
    std::fs::write(&source, "new").unwrap();
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    open_trip(&drive, cx);
    drive.update(cx, |d, cx| d.dropped(vec![source.clone()], cx));
    cx.run_until_parked();
    drive.read_with(cx, |d, _| assert!(matches!(d.dialogs.open().unwrap().modal, Modal::Told { .. })));
    // To close it sends nothing, and the next try asks again.
    cx.simulate_keystrokes("escape");
    assert!(asks(&fake, "upload-tree").is_empty() && asks(&fake, "share-told").is_empty());
    drive.update(cx, |d, cx| d.dropped(vec![source.clone()], cx));
    press("modal-ok", cx);
    until("the upload", &drive, cx, |_| asks(&fake, "upload-tree").len() == 1);
    assert_eq!((&asks(&fake, "share-told")[0]["vault"], &asks(&fake, "upload-tree")[0]["vault"]), (&json!(TRIP), &json!(TRIP)));
}

#[gpui::test]
fn a_move_names_who_gains_access_and_waits_for_the_answer(cx: &mut TestAppContext) {
    let s = state(json!([share(TRIP, "Trip", "contribute")]));
    let fake = beside(s, |r| (text(r, "op") == "share-move").then(|| Ok(json!({"files": 2, "folders": 0, "bytes": 5, "copy": r["copy"], "confirm": "c1",
        "gains": [{"name": "Anna", "role": "read"}], "destination": "Trip", "note": "", "move": "m"}))));
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    press("row-1", cx);
    drive.update(cx, |d, cx| d.ask_share_move(cx));
    press("to-vault-0", cx);
    until("the people", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::Audience { .. })));
    // So far it was only asked what would happen.
    let moves = asks(&fake, "share-move");
    assert!(moves.len() == 1 && moves[0]["confirm"].is_null() && moves[0]["from"].is_null() && moves[0]["to"] == TRIP && moves[0]["items"] == json!(["a.txt"]));
    press("modal-ok", cx);
    until("the move", &drive, cx, |d| !d.dialogs.is_open() && asks(&fake, "share-move").len() == 2);
    // The confirmation is about the people that were shown, and the notice
    // of the recovery comes before the first byte.
    assert_eq!(asks(&fake, "share-move")[1]["confirm"], "c1");
    assert_eq!(asks(&fake, "share-told").len(), 1);
}

#[gpui::test]
fn a_person_is_invited_and_their_device_needs_the_typed_code(cx: &mut TestAppContext) {
    let s = state(json!([share(TRIP, "Trip", "owner")]));
    let fake = beside(s, |r| Some(Ok(match text(r, "op") {
        "share-invite" => json!({"code": "share-1-2", "service": "https://drive.example", "expiresAt": 9}),
        "share-people" => json!({"people": [{"member": "m1", "name": "Anna", "role": "manage", "state": "active", "devices": []}]}),
        "pairings" if r["vault"] == TRIP => json!({"pairings": [{"request": "q1", "device": "d1", "platform": "linux", "capabilities": "read,contribute,manage", "member": "m1", "expiresAt": 9}]}),
        "devices" => json!({"devices": []}),
        _ => return None,
    })));
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    open_trip(&drive, cx);
    press("nav-settings", cx);
    press("nav-people", cx);
    until("the people", &drive, cx, |d| d.people.len() == 1);
    press("invite", cx);
    cx.simulate_input("Berta");
    press("role-1", cx);
    press("modal-ok", cx);
    until("the code", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::Invited { .. })));
    let asked = &asks(&fake, "share-invite")[0];
    assert_eq!((&asked["name"], &asked["role"], &asked["vault"]), (&json!("Berta"), &json!("contribute"), &json!(TRIP)));
    press("copy-share-code", cx);
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("share-1-2"));
    cx.simulate_keystrokes("escape");
    press("nav-devices", cx);
    until("the request", &drive, cx, |d| !d.pairings.is_empty() && !d.people.is_empty());
    press("approve-0", cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // Without a code nothing is approved.
    press("modal-ok", cx);
    assert!(asks(&fake, "approve").is_empty());
    drive.update(cx, |d, cx| {
        d.fields.code.update(cx, |f, cx| f.set("AAAAA", None, cx));
        d.fields.label.update(cx, |f, cx| f.set("laptop", None, cx));
    });
    press("modal-ok", cx);
    until("the approval", &drive, cx, |_| asks(&fake, "approve").len() == 1);
    // The window gives no rights: they come from the signed invitation.
    let a = &asks(&fake, "approve")[0];
    assert_eq!((&a["code"], &a["capabilities"], &a["vault"]), (&json!("AAAAA"), &json!(0), &json!(TRIP)));
}

#[gpui::test]
fn the_first_shared_folder_asks_for_the_passphrase(cx: &mut TestAppContext) {
    let s = state(json!([]));
    let fake = beside(s, |r| match (text(r, "op"), text(r, "passphrase")) {
        ("share-join", "") => Some(Err("needs the passphrase".into())),
        ("share-join", _) => Some(Ok(json!({"vault": "bb02", "role": "read", "fingerprint": "ABCDE FGHIJ", "expiresAt": 9}))),
        _ => None,
    });
    let (drive, cx) = fake.open(cx);
    opened(&drive, cx);
    drive.update(cx, |d, cx| d.ask_join_share(cx));
    cx.run_until_parked();
    cx.simulate_input("share-1-2");
    press("modal-ok", cx);
    until("the question", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::JoinShare { pass: true, .. })));
    drive.update(cx, |d, cx| d.fields.present.update(cx, |f, cx| f.set("a good passphrase", None, cx)));
    press("modal-ok", cx);
    until("the code", &drive, cx, |d| matches!(d.dialogs.open().map(|o| &o.modal), Some(Modal::ShareState { .. })));
    assert_eq!(super::tests::spot("copy-share-code", cx).label, "Copy the code");
    drive.read_with(cx, |d, cx| assert_eq!(d.fields.present.read(cx).text(), ""));
}

#[gpui::test]
fn a_person_without_a_vault_of_their_own_opens_a_shared_folder(cx: &mut TestAppContext) {
    let s = state(json!([share(TRIP, "Trip", "read")]));
    {
        let mut s = s.lock().unwrap();
        s["vault"] = Value::Null;
        s["account"] = json!({"signedIn": true, "service": "https://drive.example"});
    }
    let fake = beside(s.clone(), |_| None);
    let (drive, cx) = fake.open(cx);
    until("the first page", &drive, cx, |d| d.phase == Phase::NoVault);
    press("open-share-0", cx);
    until("the shared folder", &drive, cx, |d| d.phase == Phase::Open && rows(d) == ["aa01.txt"]);
    // One can join another one, but only an own vault starts one.
    press("nav-shared", cx);
    assert!(spots("share-join", cx).len() == 1 && spots("share-new", cx).is_empty());
    // Closed, the computer asks for the passphrase and not for a new vault.
    {
        let mut s = s.lock().unwrap();
        s["sharedLocked"] = json!(true);
        s["shared"][0]["locked"] = json!(true);
    }
    until("the lock", &drive, cx, |d| d.phase == Phase::Locked);
}
