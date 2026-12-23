//! Changes of a device whose view of the vault is older than the vault.

mod common;

use common::*;
use drive_archive::model::{OpKind, Operation};
use drive_archive::ErrorKind;
use serde_json::json;

#[test]
fn an_operation_that_replay_would_skip_is_refused_before_signing() {
    let (store, mut a, _) = vault();
    let root = a.state.root();
    let gone = folder(&mut a, root, "gone");
    let one = folder(&mut a, root, "one");
    let two = folder(&mut a, root, "two");
    // Devices that have not seen what comes next.
    let mut stale: Vec<_> = (0..5).map(|_| open(&store, a.state.clone())).collect();
    let mut b = stale.pop().unwrap();
    a.commit(vec![Operation::new(OpKind::Trash, gone)], &[])
        .unwrap();
    a.commit(vec![Operation::new(OpKind::Purge, gone)], &[])
        .unwrap();
    view(
        &mut a,
        "moveItem",
        json!({"id": one.hex(), "folder": two.hex()}),
    )
    .unwrap();
    let (head, records) = (a.head(), store.records());

    // Every request is checked again on the head that the other device made.
    let e = view(&mut b, "newFolder", json!({"id": gone.hex(), "name": "x"})).unwrap_err();
    assert!(e.message.starts_with("missing destination"), "{e}");
    assert_eq!(e.kind, ErrorKind::Missing);
    for (op, req) in [
        ("renameItem", json!({"id": gone.hex(), "name": "y"})),
        ("trashItem", json!({"id": gone.hex()})),
        ("moveItem", json!({"id": two.hex(), "folder": one.hex()})),
        ("moveItem", json!({"id": one.hex(), "folder": gone.hex()})),
    ] {
        let mut b = stale.pop().unwrap();
        assert!(b.head().0 < head.0);
        assert!(view(&mut b, op, req).is_err(), "{op}");
    }
    // The guard itself, for callers without checks of their own.
    let mut cycle = Operation::new(OpKind::Move, two);
    cycle.parent_id = Some(one);
    let mut into = Operation::new(OpKind::CreateFolder, drive_archive::Id::random());
    into.parent_id = Some(gone);
    into.name = Some(b"x".to_vec());
    for op in [cycle, into, Operation::new(OpKind::Trash, gone)] {
        let e = b.commit(vec![op], &[]).unwrap_err();
        assert!(e.message.contains("nothing was changed"), "{e}");
    }
    b.reload().unwrap();
    assert_eq!(b.head(), head);
    assert_eq!(store.records(), records, "nothing was published");
    assert!(b.catalog.anomalies.is_empty());
}

#[test]
fn a_purge_never_takes_what_another_device_restored() {
    let (store, mut a, _) = vault();
    let root = a.state.root();
    let f = file(&mut a, root, "a.txt", b"kept");
    view(&mut a, "trashItem", json!({"id": f.hex()})).unwrap();
    let mut b = open(&store, a.state.clone());
    let shown = view(&mut b, "trashList", json!({})).unwrap()["items"][0]["trashed"].clone();
    view(&mut a, "untrashItem", json!({"id": f.hex()})).unwrap();
    let e = view(&mut b, "purgeItem", json!({"id": f.hex()})).unwrap_err();
    assert!(e.message.contains("restored"), "{e}");
    // In the trash once more, but not as the owner saw it.
    view(&mut a, "trashItem", json!({"id": f.hex()})).unwrap();
    b.reload().unwrap();
    let old = json!({"id": f.hex(), "trashed": shown});
    assert!(view(&mut b, "purgeItem", old).is_err());
    assert!(!b.catalog.nodes[&f].purged);
    let now = view(&mut b, "trashList", json!({})).unwrap()["items"][0]["trashed"].clone();
    view(&mut b, "purgeItem", json!({"id": f.hex(), "trashed": now})).unwrap();
    assert!(b.catalog.nodes[&f].purged);
}
