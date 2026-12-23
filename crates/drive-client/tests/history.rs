//! A history that forks, that lost its end, or whose end is damaged: what a
//! device refuses, and how an owner device resolves it.

mod common;

use std::sync::Arc;

use common::*;
use drive_archive::{Digest, ErrorKind};
use drive_client::pairing::{PairingKeys, PAIRABLE};
use drive_client::resolve::{confirmation, examine, overview, resolve_history, Decision, Head};
use drive_client::state::DeviceState;
use drive_client::*;

fn refusal(store: &Shared, state: &DeviceState) -> drive_archive::ArchiveError {
    let r = Session::open(Arc::new(store.clone()), state.clone(), clock);
    r.err().expect("the vault opened")
}

fn head(s: &Session) -> Head {
    let (number, digest) = s.head();
    Head { number, digest }
}

fn resolve(
    store: &Shared,
    state: &DeviceState,
    keep: Digest,
    lost: Option<Head>,
    typed: &str,
) -> Result<Session> {
    resolve_history(
        Arc::new(store.clone()),
        state.clone(),
        clock,
        keep,
        lost,
        typed,
    )
}

#[test]
fn an_owner_continues_after_a_restored_older_database() {
    let (store, mut a, kit) = vault();
    let root = a.state.root();
    file(&mut a, root, "kept.txt", b"kept");
    let keys = PairingKeys::generate();
    let mut b = open(&store, pair(&store, &mut a, &keys, PAIRABLE));
    let old = store.copy();
    let kept = head(&a);
    for name in ["lost1.txt", "lost2.txt"] {
        file(&mut a, root, name, b"x");
    }
    b.reload().unwrap();
    let lost = head(&b);
    let refused = |state: &DeviceState| {
        assert!(refusal(&old, state).message.contains("rolled back"));
    };
    refused(&a.state);
    refused(&b.state);
    let d = examine(&old, &a.state).unwrap();
    assert_eq!(
        d,
        Decision::LostTail {
            head: kept.clone(),
            lost: lost.clone()
        }
    );
    let text = confirmation(std::slice::from_ref(&lost));
    assert_eq!(
        overview(&old, &a.state).unwrap()["choices"][0]["confirm"],
        *text
    );

    // Only the words of this choice, only an owner device, only this head.
    assert!(resolve(&old, &a.state, kept.digest, None, "yes").is_err());
    assert!(resolve(&old, &a.state, lost.digest, None, &text).is_err());
    assert!(resolve(&old, &b.state, kept.digest, None, &text).is_err());
    refused(&a.state);

    let mut s = resolve(&old, &a.state, kept.digest, None, &text).unwrap();
    file(&mut s, root, "after.txt", b"after");
    let mut other = open(&old, b.state.clone());
    file(&mut other, root, "b.txt", b"b");
    assert!(other.catalog.lookup("/lost1.txt").is_none());
    recovery::open_clean(kit, vec![old.source().unwrap()]).unwrap();
    assert!(resolve(&old, &other.state, kept.digest, None, &text).is_err());

    // The continuation excuses nothing twice: a store that goes back to it
    // later is a rollback for the devices that went on.
    let again = old.copy();
    file(&mut other, root, "c.txt", b"c");
    assert!(refusal(&again, &other.state)
        .message
        .contains("rolled back"));
}

#[test]
fn an_owner_that_saw_less_continues_for_a_device_that_saw_more() {
    let (store, mut a, _) = vault();
    let root = a.state.root();
    let keys = PairingKeys::generate();
    let state = pair(&store, &mut a, &keys, PAIRABLE);
    let old = store.copy();
    let (kept, before) = (head(&a), a.state.clone());
    let mut b = open(&store, state);
    file(&mut b, root, "lost.txt", b"x");
    assert_eq!(examine(&old, &before).unwrap(), Decision::None);
    assert!(resolve(&old, &before, kept.digest, None, "").is_err());
    let lost = head(&b);
    let text = confirmation(std::slice::from_ref(&lost));
    resolve(&old, &before, kept.digest, Some(lost), &text).unwrap();
    open(&old, b.state.clone());
    // What is part of the history is never abandoned.
    let part = head(&open(&store, before.clone()));
    let text = confirmation(std::slice::from_ref(&part));
    assert!(resolve(&store, &before, part.digest, Some(part.clone()), &text).is_err());
}

#[test]
fn an_owner_keeps_either_branch_of_a_fork() {
    for first in [true, false] {
        let (store, mut a, _) = vault();
        let root = a.state.root();
        file(&mut a, root, "both.txt", b"x");
        let start = a.state.clone();
        let side = store.copy();
        let mut other = open(&side, start.clone());
        file(&mut a, root, "one.txt", b"1");
        file(&mut other, root, "two.txt", b"2");
        file(&mut other, root, "three.txt", b"3");
        for (k, v) in side.memory.objects() {
            let _ = store.put(&k, &v);
        }
        for state in [&a.state, &other.state, &start] {
            assert!(refusal(&store, state).message.contains("forks"));
        }
        let (one, two) = (head(&a), head(&other));
        let (keep, drop) = if first { (one, two) } else { (two, one) };
        let v = overview(&store, &a.state).unwrap();
        assert_eq!(
            (&v["kind"], v["choices"].as_array().unwrap().len()),
            (&"fork".into(), 2)
        );
        assert!(v.to_string().contains("three.txt"));
        let text = confirmation(&[drop]);
        store.take_on(keep.digest);
        let mut s = resolve(&store, &start, keep.digest, None, &text).unwrap();
        file(&mut s, root, "next.txt", b"n");
        for state in [&a.state, &other.state] {
            let mut d = open(&store, state.clone());
            assert_eq!(d.catalog.lookup("/one.txt").is_some(), first);
            assert_eq!(d.catalog.lookup("/two.txt").is_some(), !first);
            let made = folder(&mut d, root, "w");
            view(&mut d, "trashItem", serde_json::json!({ "id": made.hex() })).unwrap();
        }
    }
}

/// The key and bytes of the newest revision.
fn newest(store: &Shared, s: &Session) -> (String, Vec<u8>) {
    let digest = s.head().1;
    let mut all = store.memory.objects().into_iter();
    all.find(|(_, v)| Digest::of(v) == digest).unwrap()
}

/// The store with other bytes in place of one record, or without it.
fn with(store: &Shared, key: &str, bytes: Option<&[u8]>) -> Shared {
    let mut all = store.memory.objects();
    all.remove(key);
    all.extend(bytes.map(|b| (key.to_string(), b.to_vec())));
    let out = Shared::new();
    out.memory.load(all).unwrap();
    out
}

#[test]
fn a_damaged_end_and_a_newer_format_are_never_the_present_state() {
    let (store, mut a, _) = vault();
    let root = a.state.root();
    // A device that saw nothing of what comes now, so that no rollback
    // check helps it.
    let state = a.state.clone();
    file(&mut a, root, "a.txt", b"a");
    let (key, bytes) = newest(&store, &a);
    open(&store, state.clone());

    for at in [0, 9, bytes.len() / 2, bytes.len() - 1] {
        let mut bad = bytes.clone();
        bad[at] ^= 1;
        let e = refusal(&with(&store, &key, Some(&bad)), &state);
        let told = e.message.contains("security warning") || e.message.contains("update this app");
        assert!(told, "byte {at}: {e}");
    }
    let mut last = bytes.clone();
    *last.last_mut().unwrap() ^= 1;
    let e = refusal(&with(&store, &key, Some(&last)), &state);
    assert!(e.message.contains("security warning: a revision"), "{e}");

    // A revision in the middle is gone.
    file(&mut a, root, "b.txt", b"b");
    let e = refusal(&with(&store, &key, None), &state);
    assert!(e.message.contains("security warning: revisions"), "{e}");

    // A record of a newer format version.
    let mut version = bytes.clone();
    version[8..10].copy_from_slice(&99u16.to_be_bytes());
    let newer = with(&store, &key, Some(&version));
    let e = refusal(&newer, &state);
    assert_eq!(e.kind, ErrorKind::Unsupported, "{e}");
    assert!(e.message.contains("update this app"));

    // A damaged manifest costs only its file.
    let id = a.catalog.lookup("/b.txt").unwrap();
    let m = a.catalog.nodes[&id]
        .current_version()
        .unwrap()
        .manifest_digest;
    let (mk, mut mb) = store
        .memory
        .objects()
        .into_iter()
        .find(|(_, v)| Digest::of(v) == m)
        .unwrap();
    *mb.last_mut().unwrap() ^= 1;
    assert!(open(&with(&store, &mk, Some(&mb)), state)
        .catalog
        .lookup("/a.txt")
        .is_some());
}
