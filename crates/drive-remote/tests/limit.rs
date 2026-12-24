//! Which earlier versions the rule of a vault takes, and who may set it.

#[path = "../../drive-client/tests/common/mod.rs"]
mod common;

use std::cell::Cell;

use common::{file, open, pair, vault, Shared};
use drive_archive::model::{caps, OpKind, Operation, FLAG_SYSTEM};
use drive_archive::Id;
use drive_client::pairing::PairingKeys;
use drive_client::Session;
use drive_remote::cleanup::{Age, Trigger};
use drive_remote::limit::{answer, beyond, limit, Keep, LIMIT_NAME};
use serde_json::{json, Value};

const DAY: u64 = 86400;

thread_local!(static NOW: Cell<u64> = const { Cell::new(1_800_000_000) });

fn now() -> u64 {
    NOW.get()
}

fn long_ago() -> u64 {
    NOW.get() - 400 * DAY
}

fn version(s: &mut Session, id: Id, data: &str) -> Id {
    let staged = s.stage_bytes(data.as_bytes(), 1, "f").unwrap();
    let mut op = Operation::new(OpKind::AddVersion, id);
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    let v = staged.version_id;
    s.commit(vec![op], &[staged]).unwrap();
    v
}

fn ask(s: &mut Session, op: &str, req: Value) -> Value {
    answer(s, op, &req).unwrap().expect("an operation")
}

fn kept(s: &Session, id: Id) -> Vec<u64> {
    let n = &s.catalog.nodes[&id];
    let all = n.versions.iter().enumerate();
    all.filter(|(_, v)| !v.purged)
        .map(|(i, _)| i as u64 + 1)
        .collect()
}

/// A vault with a file of `n` versions, on a clock of the test.
fn with(n: usize) -> (Shared, Session, Id) {
    let (store, mut s, _) = vault();
    s.clock = now;
    let root = s.state.root();
    let id = file(&mut s, root, "notes.txt", b"1");
    for i in 2..=n {
        version(&mut s, id, &i.to_string());
    }
    (store, s, id)
}

#[test]
fn nothing_goes_before_the_owner_confirms_what_was_shown() {
    let (store, mut s, id) = with(5);
    let first = ask(&mut s, "versionLimit", json!({}));
    assert_eq!(
        first["rule"],
        json!({"keep": "all", "confirmed": true, "id": null})
    );
    let look = ask(
        &mut s,
        "previewVersionLimit",
        json!({"keep": "last", "n": 3}),
    );
    assert_eq!((&look["versions"], &look["files"]), (&json!(2), &json!(1)));
    assert_eq!(limit(&s).unwrap().keep, Keep::All, "a look sets nothing");

    let set = ask(&mut s, "setVersionLimit", json!({"keep": "last", "n": 3}));
    assert_eq!(set["waits"], true);
    assert_eq!(set["list"][0]["path"], "/notes.txt");
    assert_eq!(kept(&s, id), [1, 2, 3, 4, 5]);

    // Another owner device changes the rule before the first one confirms.
    let mut other = open(&store, s.state.clone());
    let theirs = ask(
        &mut other,
        "setVersionLimit",
        json!({"keep": "last", "n": 1}),
    );
    let shown = json!({"id": set["rule"]["id"]});
    let e = answer(&mut s, "confirmVersionLimit", &shown).unwrap_err();
    assert!(e.message.contains("the rule changed"), "{e}");
    assert_eq!(kept(&s, id), [1, 2, 3, 4, 5]);

    let set = ask(
        &mut other,
        "setVersionLimit",
        json!({"keep": "last", "n": 3}),
    );
    assert_ne!(set["rule"]["id"], theirs["rule"]["id"]);
    let before = other.head().0;
    let done = ask(
        &mut other,
        "confirmVersionLimit",
        json!({"id": set["rule"]["id"]}),
    );
    assert_eq!(done["purged"], 2);
    assert_eq!(other.head().0, before + 1, "one signed revision");
    assert_eq!(kept(&other, id), [3, 4, 5]);
    assert_eq!(ask(&mut other, "versionLimit", json!({}))["waits"], false);
    // Again, after an answer that was lost, does no harm.
    let id_now = limit(&other).unwrap().id.unwrap().hex();
    let again = ask(&mut other, "confirmVersionLimit", json!({"id": id_now}));
    assert_eq!(again["purged"], 0);
}

/// Between the look and the signature another device makes the oldest version
/// the current one: it stays.
#[test]
fn what_another_device_made_current_meanwhile_stays() {
    let (store, mut s, id) = with(4);
    let set = ask(&mut s, "setVersionLimit", json!({"keep": "last", "n": 2}));
    let mut other = open(&store, s.state.clone());
    let at = other.catalog.nodes[&id].versions[0].revision;
    other.restore_version("/notes.txt", at).unwrap();
    let done = ask(
        &mut s,
        "confirmVersionLimit",
        json!({"id": set["rule"]["id"]}),
    );
    assert_eq!(done["purged"], 2);
    assert_eq!(kept(&s, id), [1, 4]);
    let n = &s.catalog.nodes[&id];
    assert_eq!(n.current, Some(0));
}

#[test]
fn a_device_that_only_contributes_sets_no_rule() {
    let (store, mut s, id) = with(4);
    let keys = PairingKeys::generate();
    let state = pair(&store, &mut s, &keys, caps::READ | caps::CONTRIBUTE);
    let mut guest = open(&store, state);
    assert!(answer(
        &mut guest,
        "setVersionLimit",
        &json!({"keep": "last", "n": 1})
    )
    .is_err());

    // One that writes the file by itself.
    let staged = guest
        .stage_bytes(br#"{"keep":"last","n":1,"confirmed":true}"#, 1, LIMIT_NAME)
        .unwrap();
    let mut op = Operation::new(OpKind::CreateFile, Id::random());
    op.parent_id = Some(guest.state.system());
    op.name = Some(LIMIT_NAME.into());
    op.flags = FLAG_SYSTEM;
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    guest.commit(vec![op], &[staged]).unwrap();
    s.reload().unwrap();
    assert_eq!(limit(&s).unwrap().keep, Keep::All);

    // The owner sets one, and the guest puts a stricter one in its place.
    let set = ask(&mut s, "setVersionLimit", json!({"keep": "last", "n": 3}));
    ask(
        &mut s,
        "confirmVersionLimit",
        json!({"id": set["rule"]["id"]}),
    );
    assert_eq!(kept(&s, id), [2, 3, 4]);
    let held = limit(&s).unwrap();
    assert_eq!((held.keep, held.confirmed), (Keep::Last(3), true));
    guest.reload().unwrap();
    let node = guest
        .catalog
        .nodes
        .values()
        .find(|n| n.versions.iter().any(|v| Some(v.version_id) == held.id))
        .unwrap()
        .id;
    version(
        &mut guest,
        node,
        r#"{"keep":"last","n":1,"confirmed":true}"#,
    );
    s.reload().unwrap();
    assert_eq!(limit(&s).unwrap().keep, Keep::All, "all are kept then");
}

/// A device that may only contribute writes as many versions as the vault
/// keeps: the good one stays until the owner had the trash period to see it.
#[test]
fn a_flood_of_versions_takes_nothing_for_the_trash_period() {
    let (store, mut s, id) = with(1);
    let keys = PairingKeys::generate();
    let state = pair(&store, &mut s, &keys, caps::READ | caps::CONTRIBUTE);
    let mut guest = open(&store, state);
    // It also lies about the time.
    guest.clock = long_ago;
    let before = s.head().0;
    let start = now();
    for i in 0..3 {
        version(&mut guest, id, &format!("flood {i}"));
    }
    s.reload().unwrap();
    let head = s.head().0;
    let gone = |s: &Session, seen: &[(u64, u64)]| {
        let age = Age {
            seen: Some(seen.to_vec()),
            ..Age::default()
        };
        beyond(s, Keep::Last(3), &age).len()
    };
    // The owner who looks at the list may take it at once.
    assert_eq!(beyond(&s, Keep::Last(3), &Age::default()).len(), 1);
    assert_eq!(gone(&s, &[]), 0);
    let seen = [(before, start - 40 * DAY), (head, start)];
    for days in [1, 29, 30] {
        NOW.set(start + days * DAY);
        // Also on a device that was off for long before the flood.
        assert_eq!(gone(&s, &seen), 0, "after {days} days");
    }
    NOW.set(start + 31 * DAY);
    assert_eq!(gone(&s, &seen), 1);
    // One that came later counts from its own first look.
    assert_eq!(gone(&s, &[(head, start + 5 * DAY)]), 0);
}

/// The same by what the state of a device remembers, as a browser runs it.
#[test]
fn a_browser_remembers_long_enough_to_apply_the_rule() {
    let (_store, mut s, id) = with(1);
    let start = now();
    for i in 0..3 {
        version(&mut s, id, &i.to_string());
    }
    let gone = |s: &Session| {
        Trigger::Daily
            .beyond(s, Keep::Last(3), &Age::default())
            .len()
    };
    for day in 0..80 {
        NOW.set(start + day * DAY + day);
        s.reload().unwrap();
        assert_eq!(gone(&s), usize::from(day > 30), "day {day}");
        assert!(s.state.seen_heads.len() <= 33);
    }
}

#[test]
fn the_days_count_from_the_replacement_and_not_from_a_signed_date() {
    let (_store, mut s, id) = with(1);
    let start = now();
    NOW.set(start + 100 * DAY);
    // The first version is 100 days old when it is replaced.
    s.clock = long_ago;
    version(&mut s, id, "2");
    s.clock = now;
    let replaced = s.head().0;
    let gone = |s: &Session, seen: Option<Vec<(u64, u64)>>| {
        let age = Age {
            seen,
            ..Age::default()
        };
        beyond(s, Keep::Days(30), &age).len()
    };
    assert_eq!(gone(&s, Some(vec![(replaced, now())])), 0);
    NOW.set(start + 129 * DAY);
    let seen = vec![
        (replaced - 1, start + 100 * DAY),
        (replaced, start + 101 * DAY),
    ];
    assert_eq!(gone(&s, Some(seen.clone())), 0);
    NOW.set(start + 131 * DAY);
    assert_eq!(gone(&s, Some(seen)), 1);
    // A device that came later counts from its first look.
    assert_eq!(gone(&s, Some(vec![(replaced, start + 120 * DAY)])), 0);

    // Made current again and replaced again: the days start again.
    let at = s.catalog.nodes[&id].versions[0].revision;
    s.restore_version("/notes.txt", at).unwrap();
    version(&mut s, id, "3");
    let seen = Some(vec![(s.head().0, now())]);
    NOW.set(start + 140 * DAY);
    assert_eq!(gone(&s, seen), 0);
}
