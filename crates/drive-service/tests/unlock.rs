//! What a client does with a history that it opens again: it goes on from
//! what it kept, and it refuses an end that it cannot read. Needs
//! DRIVE_TEST_DATABASE_URL.

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use common::*;
use drive_client::state::DeviceState;
use drive_client::Session;
use drive_remote::VaultStore;
use serde_json::{json, Value};

fn world() -> Option<World> {
    let w = World::new();
    if w.is_none() {
        skip("DRIVE_TEST_DATABASE_URL is not set");
    }
    w
}

fn names(desk: &Desk) -> Vec<String> {
    let r = desk.ok(&["ls", "/"]);
    let entries = r["entries"].as_array().unwrap_or_else(|| panic!("{r}"));
    let names = entries.iter().map(|e| e["name"].as_str().unwrap());
    names.map(String::from).collect()
}

#[test]
fn a_second_unlock_of_the_daemon_asks_only_for_what_is_new() {
    let Some(w) = world() else { return };
    let mut desk = Desk::new(&w);
    let settings = desk.d.home.join("state/settings.json");
    let (proxy, asked) = counting(&w.service.url, &["/revisions?from=1&", "/records HTTP"]);
    let text = std::fs::read_to_string(&settings).unwrap();
    std::fs::write(&settings, text.replace(&w.service.url, &proxy)).unwrap();
    let mut s = desk.session(&w);
    for i in 0..40 {
        add_file(&mut s, &format!("file {i}.txt"), &sample(100, "x"));
    }
    let cache = desk.d.home.join("state/vault.cache");
    let unlock = |desk: &mut Desk, asked: &AtomicUsize| {
        desk.d.restart("");
        let before = asked.load(Ordering::SeqCst);
        desk.unlock();
        asked.load(Ordering::SeqCst) - before
    };
    let whole = unlock(&mut desk, &asked);
    let old = std::fs::read(&cache).unwrap();
    assert!(!contains(&old, b"file 1.txt"));
    // It reads neither the history nor a record again. What the background
    // asks about the head at the same time does not count.
    let second = unlock(&mut desk, &asked);
    assert!(whole > 0 && second == 0, "{second} and {whole} requests");
    let all = names(&desk);
    assert_eq!(all.len(), 40);

    // A change by another device, and one by this one.
    s.refresh().unwrap();
    s.mkdir("/theirs").unwrap();
    assert!(unlock(&mut desk, &asked) <= whole);
    desk.ok(&["mkdir", "/ours"]);
    let now = std::fs::read(&cache).unwrap();
    assert!(now.len() > old.len());
    unlock(&mut desk, &asked);
    assert_eq!(names(&desk).len(), 42);

    // One from before the last verified head, a changed one, and none.
    let mut changed = now.clone();
    changed[now.len() / 2] ^= 1;
    for bytes in [&old, &changed, &Vec::new()] {
        std::fs::write(&cache, bytes).unwrap();
        unlock(&mut desk, &asked);
        assert_eq!(names(&desk).len(), 42);
        let again = std::fs::read(&cache).unwrap();
        assert!(again.len() > old.len() && again != changed);
    }
    // The end that a crash cut in two.
    let mut cut = std::fs::read(&cache).unwrap();
    let whole = cut.len();
    cut.extend_from_slice(&[0, 0, 0, 90, 1, 2, 3]);
    std::fs::write(&cache, &cut).unwrap();
    unlock(&mut desk, &asked);
    desk.ok(&["mkdir", "/after"]);
    assert_eq!(std::fs::read(&cache).unwrap()[..whole], cut[..whole]);
    unlock(&mut desk, &asked);
    assert_eq!(names(&desk).len(), 43);
}

/// Serves the newest revision with other bytes, and puts it back.
struct Newest<'a>(&'a World);

impl Newest<'_> {
    fn is(&self, bytes: &str) {
        self.0.sql(&format!(
            "UPDATE revisions SET bytes = {bytes} WHERE number = (SELECT max(number) FROM revisions)"
        ));
    }
    fn keep(&self) {
        self.0
            .sql("CREATE TABLE IF NOT EXISTS kept (number BIGINT, bytes BYTEA)");
        self.0.sql(
            "INSERT INTO kept SELECT number, bytes FROM revisions ORDER BY number DESC LIMIT 1",
        );
    }
    fn back(&self) {
        self.0
            .sql("UPDATE revisions r SET bytes = k.bytes FROM kept k WHERE k.number = r.number");
    }
}

const DAMAGED: &str = "set_byte(bytes, length(bytes) - 1, get_byte(bytes, length(bytes) - 1) # 1)";
const NEWER: &str = "set_byte(set_byte(bytes, 8, 0), 9, 99)";

#[test]
fn the_daemon_tells_a_damaged_and_a_newer_revision_and_changes_nothing() {
    let Some(w) = world() else { return };
    let mut desk = Desk::new(&w);
    desk.ok(&["mkdir", "/mine"]);
    let mut other = desk.session(&w);
    for (n, (bytes, field, words)) in [
        (DAMAGED, "securityWarning", "security warning"),
        (NEWER, "updateNeeded", "update this app"),
    ]
    .into_iter()
    .enumerate()
    {
        let newest = Newest(&w);
        other.refresh().unwrap();
        other.mkdir(&format!("/theirs {n}")).unwrap();
        newest.keep();
        newest.is(bytes);
        // In the open vault, and at an unlock with and without the cache.
        for turn in 0..3 {
            if turn > 0 {
                if turn == 2 {
                    std::fs::remove_file(desk.d.home.join("state/vault.cache")).unwrap();
                }
                desk.d.restart("");
                let r = desk.ok(&["unlock", "--passphrase-file", &desk.at("pass")]);
                assert!(r["note"].as_str().unwrap().contains(words), "{r}");
            }
            let why = desk.refused(&["mkdir", "/never"]);
            assert!(why.contains(words), "{why}");
            let status = desk.ok(&["status"]);
            assert!(status[field].as_str().unwrap().contains(words), "{status}");
            let fields = ["securityWarning", "updateNeeded"];
            assert_eq!(fields.iter().filter(|f| !status[**f].is_null()).count(), 1);
        }
        newest.back();
        desk.ok(&["mkdir", &format!("/after {n}")]);
        let status = desk.ok(&["status"]);
        assert!(status[field].is_null(), "{status}");
    }
    assert_eq!(names(&desk).len(), 5);
}

fn web(req: Value) -> Result<Value, (String, String)> {
    let (text, _) = drive_web::call_with(&req.to_string(), &[], clock);
    let v: Value = serde_json::from_str(&text).unwrap();
    let text = |f: &str| v["error"][f].as_str().unwrap().to_string();
    match v.get("error") {
        Some(_) => Err((text("kind"), text("message"))),
        None => Ok(v["ok"].clone()),
    }
}

#[test]
fn a_browser_tells_a_damaged_and_a_newer_revision_and_changes_nothing() {
    let Some(w) = world() else { return };
    let connect = json!({"op": "connect", "base": w.service.url, "token": w.idp.token("owner")});
    web(connect).unwrap();
    web(json!({"op": "createVault", "label": "one"})).unwrap();
    let sealed = web(json!({"op": "sealState", "passphrase": "unlock", "workFactor": 10})).unwrap();
    let sealed = sealed["state"].clone();
    let bytes = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        sealed.as_str().unwrap(),
    )
    .unwrap();
    let state = DeviceState::unseal(&bytes, "unlock".to_string().into()).unwrap();
    let store = VaultStore {
        remote: w
            .store("owner")
            .with_device(state.device(), &state.keys().unwrap().device.seed()),
        vault: state.vault(),
    };
    let mut other = Session::open(Arc::new(store), state, clock).unwrap();

    // What the page keeps for its next unlock, in the chunks as they came.
    let raw = |req: Value, input: &[u8]| {
        let (text, out) = drive_web::call_with(&req.to_string(), input, clock);
        assert!(text.starts_with("{\"ok\""), "{text}");
        (
            serde_json::from_str::<Value>(&text).unwrap()["ok"].clone(),
            out,
        )
    };
    let keep = || {
        let (r, out) = raw(json!({"op": "keepVault"}), &[]);
        (r["write"].as_str().unwrap().to_string(), out)
    };
    let mark = || raw(json!({"op": "sealHead"}), &[]).1;
    let (what, first) = keep();
    assert_eq!(what, "whole");
    assert_eq!(keep().0, "nothing");
    web(json!({"op": "newFolder", "name": "kept"})).unwrap();
    let (what, second) = keep();
    assert_eq!(what, "more");
    assert!(second.len() < first.len());
    let open = json!({"op": "openVault", "state": sealed, "passphrase": "unlock"});
    let head = web(json!({"op": "vault"})).unwrap()["head"].clone();
    let m = mark();
    // The second session goes on where the first ended, so it has nothing to
    // write. With a chunk that is lost, or changed, everything is read.
    for (chunks, then) in [
        (vec![&first[..], &second], "nothing"),
        (vec![&first], "whole"),
        (vec![&second, &first], "whole"),
        (vec![&first, &second[..second.len() - 1]], "whole"),
    ] {
        for c in chunks {
            raw(json!({"op": "keptVault"}), c);
        }
        raw(open.clone(), &m);
        assert_eq!(keep().0, then);
        assert_eq!(web(json!({"op": "vault"})).unwrap()["head"], head);
    }
    raw(json!({"op": "keepFailed"}), &[]);
    assert_eq!(keep().0, "whole");
    for (n, (bytes, kind, words)) in [
        (DAMAGED, "authentication", "security warning"),
        (NEWER, "unsupported", "update this app"),
    ]
    .into_iter()
    .enumerate()
    {
        let newest = Newest(&w);
        other.refresh().unwrap();
        other.mkdir(&format!("/theirs {n}")).unwrap();
        newest.keep();
        newest.is(bytes);
        let open = json!({"op": "openVault", "state": sealed, "passphrase": "unlock"});
        for req in [
            json!({"op": "refresh"}),
            json!({"op": "newFolder", "name": "never"}),
            open.clone(),
        ] {
            let (k, why) = web(req.clone()).unwrap_err();
            assert!(why.contains(words), "{req}: {why}");
            assert_eq!(k, kind, "{req}: {why}");
        }
        newest.back();
        web(open).unwrap();
        web(json!({"op": "newFolder", "name": format!("after {n}")})).unwrap();
    }
}

static LATER: AtomicBool = AtomicBool::new(false);

/// The time, and a day and an hour more once `LATER` is set.
fn moved() -> u64 {
    clock()
        + if LATER.load(Ordering::SeqCst) {
            25 * 3600
        } else {
            0
        }
}

/// A service that answers, but not about the history.
#[test]
fn a_history_that_is_kept_back_for_a_day_is_a_warning() {
    let Some(w) = world() else { return };
    let connect = json!({"op": "connect", "base": w.service.url, "token": w.idp.token("owner")});
    web(connect).unwrap();
    web(json!({"op": "createVault", "label": "one"})).unwrap();
    let warning = || web(json!({"op": "vault"})).unwrap()["historyWarning"].clone();
    // The session keeps the clock that it was opened with.
    let sealed = web(json!({"op": "sealState", "passphrase": "unlock", "workFactor": 10})).unwrap();
    let open = json!({"op": "openVault", "state": sealed["state"], "passphrase": "unlock"});
    let (text, _) = drive_web::call_with(&open.to_string(), &[], moved);
    assert!(text.starts_with("{\"ok\""), "{text}");
    // The clock of the history has whole seconds.
    lasts(std::time::Duration::from_millis(1100));
    assert!(warning().is_null());
    w.sql("ALTER TABLE revisions RENAME COLUMN bytes TO hidden");
    assert!(web(json!({"op": "refresh"})).is_err());
    web(json!({"op": "coverage"})).unwrap();
    // Less than a day old: no warning yet.
    assert!(warning().is_null());
    LATER.store(true, Ordering::SeqCst);
    let why = warning();
    assert!(why.as_str().unwrap().contains("security warning"), "{why}");
    assert!(why.as_str().unwrap().contains("could not be checked since"));
    w.sql("ALTER TABLE revisions RENAME COLUMN hidden TO bytes");
    web(json!({"op": "refresh"})).unwrap();
    assert!(warning().is_null());
}
