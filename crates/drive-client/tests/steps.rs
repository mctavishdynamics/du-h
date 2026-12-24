//! A running session takes over what is new without reading the rest again.
//! Its result is that of a device that reads everything, it judges every
//! record as strictly, and its cost does not grow with the vault.

mod common;

use std::time::{Duration, Instant};

use common::*;
use drive_archive::layout;
use drive_archive::model::{caps, OpKind, Operation};
use drive_archive::Id;
use drive_client::pairing::{PairingKeys, PAIRABLE};
use drive_client::*;
use serde_json::json;

/// Everything that a session shows of the vault.
fn shown(s: &Session) -> String {
    let mut revisions: Vec<String> = s.archive.revisions.keys().map(|d| d.hex()).collect();
    revisions.sort();
    let mut manifests: Vec<String> = s.archive.manifests.keys().map(|d| d.hex()).collect();
    manifests.sort();
    let chain: Vec<String> = s
        .history
        .chain
        .iter()
        .map(|&i| {
            let n = &s.history.nodes[i];
            format!("{} {} {:?} {}", n.number, n.digest, n.state, n.signer_caps)
        })
        .collect();
    let mut nodes: Vec<String> = s.catalog.nodes.values().map(|n| format!("{n:?}")).collect();
    for id in s.catalog.nodes.keys() {
        let children = s.catalog.children(*id);
        nodes.push(format!(
            "{:?}",
            children.iter().map(|n| n.id).collect::<Vec<_>>()
        ));
    }
    let state = &s.state;
    format!(
        "{revisions:#?}{manifests:#?}{chain:#?}{:?}{:?}{nodes:#?}{:?}{}{:?}{:?}{}{:?}",
        s.history.branches,
        s.history.highest_found,
        s.catalog.anomalies,
        s.catalog.revision,
        s.recovery,
        state.grants,
        state.last_head_digest,
        state.continuations,
    )
}

#[test]
fn a_session_that_goes_on_shows_what_a_whole_read_shows() {
    let (store, mut a, _) = vault();
    let root = a.state.root();
    let keys = PairingKeys::generate();
    let mut b = open(&store, pair(&store, &mut a, &keys, PAIRABLE));
    let mut check = |a: &mut Session, step: &str| {
        a.reload().unwrap();
        let whole = open(&store, a.state.clone());
        assert_eq!(shown(a), shown(&whole), "{step}");
        b.reload().unwrap();
        let whole = open(&store, b.state.clone());
        assert_eq!(shown(&b), shown(&whole), "{step}, the other device");
    };
    let one = folder(&mut a, root, "one");
    let two = folder(&mut a, one, "two");
    check(&mut a, "folders");
    let f = file(&mut a, two, "a.txt", b"first");
    check(&mut a, "a file");
    for (op, req) in [
        ("renameItem", json!({"id": f.hex(), "name": "b.txt"})),
        ("moveItem", json!({"id": f.hex(), "folder": root.hex()})),
        ("trashItem", json!({"id": two.hex()})),
        ("untrashItem", json!({"id": two.hex()})),
        ("trashItem", json!({"id": one.hex()})),
        ("purgeItem", json!({"id": one.hex()})),
    ] {
        view(&mut a, op, req).unwrap();
        check(&mut a, op);
    }
    // Changes of the authority and of the keys, and changes after them.
    let third = PairingKeys::generate();
    let state = pair(&store, &mut a, &third, caps::ALL);
    check(&mut a, "a pairing");
    let mut c = open(&store, state);
    file(&mut c, root, "c.txt", b"of the third");
    check(&mut a, "the file of the third device");
    a.revoke_device(third.device_id).unwrap();
    check(&mut a, "a removal");
    file(&mut a, root, "d.txt", b"in the new epoch");
    check(&mut a, "a file with new keys");
    a.trash("/d.txt").unwrap();
    check(&mut a, "the last step");
}

/// A copy that goes on is another one: a change of it never shows in the
/// session that it was made from.
#[test]
fn a_copy_changes_nothing_of_its_original() {
    let (_store, mut a, _) = vault();
    let root = a.state.root();
    file(&mut a, root, "a.txt", b"a");
    let before = a.clone();
    let (shown_before, head) = (shown(&before), before.head());
    file(&mut a, root, "b.txt", b"b");
    a.rename("/a.txt", "c.txt").unwrap();
    assert_eq!(before.head(), head);
    assert_eq!(shown(&before), shown_before);
    assert!(before.resolve("/a.txt").is_ok() && before.resolve("/b.txt").is_err());
}

#[test]
fn what_arrives_in_a_running_session_is_judged_like_at_an_unlock() {
    let (store, mut a, _) = vault();
    let root = a.state.root();
    file(&mut a, root, "a.txt", b"a");
    let keys = PairingKeys::generate();
    let reader = pair(&store, &mut a, &keys, caps::READ);
    let vault = a.state.vault();
    let (number, digest) = a.head();
    let new = |name: &str| {
        let mut op = Operation::new(OpKind::CreateFolder, Id::random());
        op.parent_id = Some(root);
        op.name = Some(name.as_bytes().to_vec());
        op
    };
    let sign = |ops| {
        a.sign_revision(
            number,
            digest,
            ops,
            &[],
            None,
            &a.keys.device,
            a.state.device(),
        )
    };
    let next = sign(vec![new("x")]);
    let on_next = a.sign_revision(
        number + 1,
        drive_archive::Digest::of(&next),
        vec![new("y")],
        &[],
        None,
        &a.keys.device,
        a.state.device(),
    );
    let mut damaged = next.clone();
    *damaged.last_mut().unwrap() ^= 1;
    // By a device that may only read.
    let forbidden = a.sign_revision(
        number,
        digest,
        vec![Operation::new(OpKind::Trash, a.resolve("/a.txt").unwrap())],
        &[],
        None,
        &keys.signing,
        keys.device_id,
    );
    for (what, records, says) in [
        ("damaged", vec![damaged], "security warning"),
        ("a gap", vec![on_next.clone()], "security warning"),
        ("a fork", vec![next.clone(), sign(vec![new("z")])], "forks"),
        ("forbidden", vec![forbidden], "cannot be applied"),
    ] {
        let copy = store.copy();
        let mut running = open(&copy, a.state.clone());
        let mut other = open(&copy, reader.clone());
        let before = shown(&running);
        for r in &records {
            copy.put(&layout::new_record_key(&vault), r).unwrap();
        }
        for s in [&mut running, &mut other] {
            let e = s.reload().unwrap_err();
            assert!(e.message.contains(says), "{what}: {e}");
        }
        assert_eq!(shown(&running), before, "{what}");
        // It stays an error, however often it is read.
        assert!(running.reload().is_err(), "{what}");
    }
    // Both at once and out of order are two good steps.
    let mut running = open(&store, a.state.clone());
    for r in [&on_next, &next] {
        store.put(&layout::new_record_key(&vault), r).unwrap();
    }
    running.reload().unwrap();
    assert_eq!(running.head().0, number + 2);
    assert!(running.resolve("/x").is_ok() && running.resolve("/y").is_ok());
}

/// The median time of a new folder. Each is a signed revision of its own.
fn a_change(s: &mut Session, name: &str) -> Duration {
    let mut all: Vec<Duration> = (0..41)
        .map(|i| {
            let t = Instant::now();
            s.mkdir(&format!("/{name} {i}")).unwrap();
            t.elapsed()
        })
        .collect();
    all.sort();
    all[all.len() / 2]
}

/// A change costs the same in a large vault. When everything was read,
/// copied and checked again, it took ten times as long at 10,000 files.
#[test]
fn a_change_at_10000_files_takes_no_longer_than_at_1000() {
    let (_store, mut s, _) = vault();
    let root = s.state.root();
    let fill = |s: &mut Session, from: usize, to: usize| {
        for i in from..to {
            file(s, root, &format!("file {i}.txt"), b"x");
        }
    };
    fill(&mut s, 0, 1000);
    let small = a_change(&mut s, "small");
    fill(&mut s, 1000, 10_000);
    let large = a_change(&mut s, "large");
    println!("a change at 1,000 files: {small:?}, at 10,000 files: {large:?}");
    assert!(large < small * 2, "{small:?} and {large:?}");
}
