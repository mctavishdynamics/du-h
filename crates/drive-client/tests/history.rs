//! A history that forks, that lost its end, or whose end is damaged: what a
//! device refuses, and how an owner device resolves it.

mod common;

use std::sync::Arc;

use common::*;
use drive_archive::model::{caps, Continuation, OpKind, Operation};
use drive_archive::{Digest, ErrorKind, Id};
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
        None,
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
        overview(&old, &a.state, clock).unwrap()["choices"][0]["confirm"],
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
        let v = overview(&store, &a.state, clock).unwrap();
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

/// Puts a revision into the store as a device with its own program would,
/// without the checks of this client.
fn forge(store: &Shared, by: &Session, ops: Vec<Operation>, over: Option<&Head>) -> Head {
    let (number, digest) = by.head();
    let over = over.map(|h| Continuation {
        abandoned_number: h.number,
        abandoned_digest: h.digest,
    });
    let (key, device) = (&by.keys.device, by.state.device());
    let bytes = by.sign_revision(number, digest, ops, &[], over, key, device);
    let at = drive_archive::layout::new_record_key(&by.state.vault());
    store.put(&at, &bytes).unwrap();
    let digest = Digest::of(&bytes);
    store.take_on(digest);
    Head {
        number: number + 1,
        digest,
    }
}

fn enroll(store: &Shared, a: &mut Session, given: u64) -> (Id, DeviceState) {
    let keys = PairingKeys::generate();
    let state = pair(store, a, &keys, given);
    a.reload().unwrap();
    (keys.device_id, state)
}

#[test]
fn a_removed_owner_device_cannot_abandon_its_removal() {
    for helped in [false, true] {
        let (store, mut a, kit) = vault();
        let root = a.state.root();
        let (gone, state) = enroll(&store, &mut a, caps::ALL);
        let (_, other) = enroll(&store, &mut a, PAIRABLE);
        let mut thief = open(&store, state);
        // What the service shows when it hides the removal.
        let hidden = store.copy();
        a.revoke_device(gone).unwrap();
        file(&mut a, root, "after.txt", b"x");
        let other = open(&store, other).state;
        let end = head(&a);

        // The removed device can also add a device first, on its old branch,
        // and let that one sign.
        if helped {
            hidden.take_on(thief.head().1);
            thief = open(&hidden, thief.state.clone());
            let (_, helper) = enroll(&hidden, &mut thief, caps::ALL);
            thief = open(&hidden, helper);
        }
        for (k, v) in hidden.memory.objects() {
            let _ = store.put(&k, &v);
        }
        forge(&store, &thief, vec![], Some(&end));
        forge(&hidden, &thief, vec![], Some(&end));
        for state in [&a.state, &other] {
            let e = refusal(&store, state);
            assert!(e.message.contains("security warning"), "{e}");
            let e = refusal(&hidden, state);
            assert!(e.message.contains("security warning"), "{e}");
        }
        let r = recovery::open_clean(kit, vec![store.source().unwrap()]);
        assert!(r.is_err(), "the kit opened a history that forks");

        // The owner goes on from the branch that removed the device.
        let v = overview(&store, &a.state, clock).unwrap();
        let choices = v["choices"].as_array().unwrap();
        let mine = choices
            .iter()
            .find(|c| c["keep"]["digest"] == *end.digest.hex())
            .unwrap();
        store.take_on(end.digest);
        let typed = mine["confirm"].as_str().unwrap();
        let s = resolve(&store, &a.state, end.digest, None, typed).unwrap();
        assert!(!s.owner_devices().contains(&gone));
        assert!(open(&store, other).catalog.lookup("/after.txt").is_some());
    }
}

/// The history loses the removal of a device, and with it the new keys.
#[test]
fn a_lost_removal_is_made_again_with_the_decision() {
    for given in [PAIRABLE, caps::ALL] {
        let (store, mut a, kit) = vault();
        let root = a.state.root();
        file(&mut a, root, "kept.txt", b"k");
        let (gone, removed) = enroll(&store, &mut a, given);
        let (_, other) = enroll(&store, &mut a, PAIRABLE);
        let (_, second) = enroll(&store, &mut a, caps::ALL);
        let (old, keep) = (store.copy(), head(&a));
        a.revoke_device(gone).unwrap();
        file(&mut a, root, "lost.txt", b"l");
        let other = open(&store, other).state;
        let second = open(&store, second).state;

        // Either owner device decides.
        for by in [&a.state, &second] {
            let old = old.copy();
            let v = overview(&old, by, clock).unwrap();
            assert_eq!((&v["kind"], &v["owner"]), (&"lost".into(), &true.into()));
            let removes = v["choices"][0]["removes"].as_array().unwrap();
            assert_eq!(removes.len(), 1, "{v}");
            assert_eq!(removes[0]["device"], *gone.hex());
            assert_eq!(removes[0]["label"], "paired");
            let typed = v["choices"][0]["confirm"].as_str().unwrap();
            let mut s = resolve(&old, by, keep.digest, None, typed).unwrap();
            // One revision: no moment in which the device has access.
            assert_eq!(s.head().0, keep.number + 1);
            file(&mut s, root, "after.txt", b"after");

            for state in [&a.state, &other, &second] {
                let mut d = open(&old, state.clone());
                assert!(d.catalog.lookup("/after.txt").is_some());
                assert!(d.catalog.lookup("/lost.txt").is_none());
                let grants = &d.history.head().unwrap().state.grants;
                let current = |g: &&drive_archive::history::GrantState| {
                    g.grant.device_id == gone && g.revoked_at.is_none()
                };
                assert_eq!(grants.values().filter(current).count(), 0);
                file(&mut d, root, &format!("{}.txt", state.device_id), b"w");
                assert_eq!(open(&old, d.state.clone()).head(), d.head());
            }
            let r = Session::open(Arc::new(old.clone()), removed.clone(), clock);
            let reads = r.is_ok_and(|s| s.catalog.lookup("/after.txt").is_some());
            assert!(!reads, "the removed device reads on");
            assert_eq!(
                examine(&old, &open(&old, by.clone()).state).unwrap(),
                Decision::None
            );
            let again = kit_copy(&kit);
            let r = recovery::open_clean(again, vec![old.source().unwrap()]).unwrap();
            assert!(r.catalog.lookup("/after.txt").is_some());
        }
    }
}

fn kit_copy(kit: &drive_archive::kit::Kit) -> drive_archive::kit::Kit {
    match drive_archive::kit::Kit::parse(&kit.render(None, None)).unwrap() {
        drive_archive::kit::KitFile::Open(k) => k,
        _ => unreachable!("no passphrase"),
    }
}

/// Both branches start the same epoch with different keys.
#[test]
fn a_fork_with_two_key_changes_is_resolved_either_way() {
    for first in [true, false] {
        let (store, mut a, _) = vault();
        let root = a.state.root();
        let (x, _) = enroll(&store, &mut a, PAIRABLE);
        let (y, _) = enroll(&store, &mut a, PAIRABLE);
        let (_, other) = enroll(&store, &mut a, caps::ALL);
        let side = store.copy();
        let mut b = open(&side, other);
        a.revoke_device(x).unwrap();
        b.revoke_device(y).unwrap();
        for (k, v) in side.memory.objects() {
            let _ = store.put(&k, &v);
        }
        let (one, two) = (head(&a), head(&b));
        let (keep, drop) = if first { (one, two) } else { (two, one) };
        store.take_on(keep.digest);
        for state in [a.state.clone(), b.state.clone()] {
            // The service has the envelopes of both branches.
            let vault = a.state.vault();
            let sent = [&store, &side].map(|s| s.envelopes(vault).unwrap());
            let store = store.copy();
            store.put_envelopes(vault, &sent.concat()).unwrap();
            let typed = confirmation(std::slice::from_ref(&drop));
            let mut s = resolve(&store, &state, keep.digest, None, &typed).unwrap();
            file(&mut s, root, "after.txt", b"1");
            for d in [&a.state, &b.state] {
                let mut d = open(&store, d.clone());
                let name = format!("{}.txt", d.state.device_id);
                file(&mut d, root, &name, b"2");
                // Neither of the two removed devices has access.
                let grants = &d.history.head().unwrap().state.grants;
                for g in grants.values().filter(|g| g.revoked_at.is_none()) {
                    assert!(![x, y].contains(&g.grant.device_id));
                }
            }
        }
    }
}

#[test]
fn an_owner_repairs_a_head_that_nobody_can_apply() {
    let (store, mut a, kit) = vault();
    let root = a.state.root();
    let node = file(&mut a, root, "a.txt", b"a");
    let (bad, state) = enroll(&store, &mut a, PAIRABLE);
    let (_, other) = enroll(&store, &mut a, PAIRABLE);
    let keep = head(&a);
    let b = open(&store, state);
    let purge = vec![Operation::new(OpKind::Purge, node)];
    let end = forge(&store, &b, purge, None);

    let e = refusal(&store, &a.state);
    assert_eq!(e.kind, ErrorKind::Invalid, "{e}");
    // The apps show the vault before it, and change nothing.
    let mut shown = Session::open(Arc::new(store.clone()), a.state.clone(), clock);
    assert!(shown.is_err());
    a.refresh().unwrap();
    assert!(a.warning().unwrap().contains(&bad.hex()));
    assert!(a.catalog.lookup("/a.txt").is_some());
    assert!(a.mkdir("/x").is_err() && a.revoke_device(bad).is_err());
    shown = Session::open_read_only(Arc::new(store.clone()), a.state.clone(), clock);
    assert_eq!(head(&shown.unwrap()), keep);
    let v = overview(&store, &a.state, clock).unwrap();
    assert_eq!((&v["kind"], &v["owner"]), (&"repair".into(), &true.into()));
    assert_eq!(v["bad"]["digest"], *end.digest.hex());
    assert_eq!(v["bad"]["device"], *bad.hex());
    let c = &v["choices"][0];
    assert_eq!(c["removes"][0]["device"], *bad.hex());
    let typed = c["confirm"].as_str().unwrap();
    // Another device sees the same and cannot decide.
    assert_eq!(overview(&store, &other, clock).unwrap()["owner"], false);
    store.take_on(keep.digest);
    assert!(resolve(&store, &other, keep.digest, None, typed).is_err());
    let mut s = resolve(&store, &a.state, keep.digest, None, typed).unwrap();
    file(&mut s, root, "after.txt", b"b");
    let o = open(&store, other);
    assert!(o.catalog.lookup("/after.txt").is_some());
    let grants = &o.history.head().unwrap().state.grants;
    assert!(grants
        .values()
        .all(|g| g.grant.device_id != bad || g.revoked_at.is_some()));
    a.refresh().unwrap();
    assert!(a.warning().is_none() && a.catalog.lookup("/after.txt").is_some());
    let r = recovery::open_clean(kit, vec![store.source().unwrap()]).unwrap();
    assert!(r.history.branches.iter().any(|b| b.abandoned));
}

/// Two owner devices that removed each other: neither can declare the branch
/// that removed it as abandoned, and each is told so.
#[test]
fn owners_that_removed_each_other_are_told() {
    let (store, mut a, _) = vault();
    let (b_id, state) = enroll(&store, &mut a, caps::ALL);
    let side = store.copy();
    let mut b = open(&side, state);
    let a_id = a.state.device();
    a.revoke_device(b_id).unwrap();
    b.revoke_device(a_id).unwrap();
    for (k, v) in side.memory.objects() {
        let _ = store.put(&k, &v);
    }
    for (s, over) in [(&a, &b), (&b, &a)] {
        store.take_on(head(s).digest);
        let typed = confirmation(&[head(over)]);
        let records = store.records();
        let e = resolve(&store, &s.state, head(s).digest, None, &typed);
        let e = e.err().expect("it does not count");
        assert!(e.message.contains("removed this device"), "{e}");
        assert_eq!(store.records(), records, "something was written");
    }
}

/// Histories that nobody forged read as before: an owner device resolved
/// one and was removed later, and an owner resolved one whose abandoned
/// branch removed another device.
#[test]
fn honest_decisions_from_before_still_count() {
    for removed_later in [true, false] {
        let (store, mut a, kit) = vault();
        let root = a.state.root();
        let (b_id, state) = enroll(&store, &mut a, caps::ALL);
        let old = store.copy();
        let start = a.state.clone();
        if removed_later {
            file(&mut a, root, "lost.txt", b"x");
        } else {
            a.revoke_device(b_id).unwrap();
        }
        let end = head(&a);
        let mut s = if removed_later {
            // The device that will be removed decides.
            let b = open(&old, state);
            forge(&old, &b, vec![], Some(&end));
            let mut s = open(&old, start);
            s.revoke_device(b_id).unwrap();
            s
        } else {
            let by = open(&old, start);
            forge(&old, &by, vec![], Some(&end));
            open(&old, by.state.clone())
        };
        file(&mut s, root, "after.txt", b"after");
        // The storage also holds the branch that was given up.
        for (k, v) in store.memory.objects() {
            let _ = old.put(&k, &v);
        }
        let s = open(&old, s.state.clone());
        assert!(s.catalog.lookup("/after.txt").is_some());
        assert!(s.history.uncounted.is_empty());
        let r = recovery::open_clean(kit, vec![old.source().unwrap()]).unwrap();
        assert!(r.catalog.lookup("/after.txt").is_some());
        assert!(r.history.branches.iter().any(|b| b.abandoned));
    }
}

/// Where the keys of a state are in memory.
fn keys_at(s: &DeviceState) -> [*const u8; 5] {
    [
        &s.owner_seed,
        &s.device_seed,
        &s.device_unwrap,
        &s.scope_access,
        &s.catalog_key,
    ]
    .map(|k| k.as_ptr())
}

#[test]
fn a_reload_copies_no_private_key() {
    let (store, mut a, _) = vault();
    let mut b = open(&store, a.state.clone());
    let before = keys_at(&a.state);
    let root = b.state.root();
    file(&mut b, root, "new.txt", b"new");
    a.reload().unwrap();
    assert_eq!(a.head(), b.head());
    assert_eq!(keys_at(&a.state), before);
    assert_eq!(keys_at(&b.state), before);

    // A state sealed before the keys had their own type holds plain strings.
    let json = serde_json::to_value(&a.state).unwrap();
    assert!(json["deviceSeed"].is_string() || json["device_seed"].is_string());
    let sealed = drive_archive::crypto::seal_passphrase(
        &serde_json::to_vec(&json).unwrap(),
        "unlock".to_string().into(),
        Some(10),
    );
    let opened = DeviceState::unseal(&sealed, "unlock".to_string().into()).unwrap();
    assert!(opened.owner_seed == a.state.owner_seed && opened.catalog_key == a.state.catalog_key);
    assert_eq!(open(&store, opened).head(), a.head());
}
