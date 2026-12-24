//! Moving files and folders into another vault: what is copied, what a stop
//! leaves, and when the source may go.

mod common;

use common::*;
use drive_archive::catalog::NodeKind;
use drive_archive::Id;
use drive_client::between::{self, Left, Move};
use drive_client::Session;
use serde_json::json;

/// One turn on an item, as a client takes it; `false` stops before the last
/// step, as a crash would.
fn turn(m: &mut Move, n: usize, from: &Session, to: &mut Session) {
    let item = m.items[n].clone();
    if !between::is_there(from, to, &item).unwrap() {
        let staged = item
            .version
            .map(|_| between::stage(from, to, &item).unwrap());
        let ops = between::add(to, &item, staged.as_ref()).unwrap();
        to.commit(ops, staged.as_slice()).unwrap();
    }
    if item.version.is_some() {
        between::verify(from, to, &item).unwrap();
    }
    m.items[n].done = true;
}

/// Through the text that a client keeps.
fn kept(m: &Move) -> Move {
    serde_json::from_str(&serde_json::to_string(m).unwrap()).unwrap()
}

fn read(s: &Session, path: &str) -> Vec<u8> {
    let id = s.catalog.lookup(path).unwrap_or_else(|| panic!("{path}"));
    let v = s.catalog.nodes[&id].current_version().unwrap();
    s.read_version(v).unwrap()
}

#[test]
fn a_folder_moves_as_it_is_and_the_source_goes_last() {
    let (_, mut a, _) = vault();
    let (_, mut b, _) = vault();
    let (ra, rb) = (a.state.root(), b.state.root());
    let top = folder(&mut a, ra, "Trip");
    let inner = folder(&mut a, top, "Photos");
    file(&mut a, inner, "one.txt", b"one");
    let two = file(&mut a, top, "two.txt", &vec![7; 300_000]);
    let gone = file(&mut a, top, "gone.txt", b"in the trash");
    view(&mut a, "trashItem", json!({"id": gone.hex()})).unwrap();
    folder(&mut b, rb, "Trip");

    // What lies in a chosen folder is not taken twice.
    let mut m = between::plan(&a, &[top, two], &b, rb, false, false).unwrap();
    assert_eq!(m.counts().0, 2);
    assert_eq!(m.items.len(), 4);
    assert!(m.trash(&a).unwrap().is_none(), "nothing is copied yet");
    while let Some(n) = m.next() {
        m = kept(&m);
        turn(&mut m, n, &a, &mut b);
    }
    // The name was taken, so the folder says that it is another one.
    assert_eq!(read(&b, "/Trip (2)/Photos/one.txt"), b"one");
    assert_eq!(read(&b, "/Trip (2)/two.txt"), vec![7; 300_000]);
    assert!(b.catalog.lookup("/Trip (2)/gone.txt").is_none());

    let ops = m.trash(&a).unwrap().unwrap();
    assert_eq!(ops.len(), 1);
    a.commit(ops, &[]).unwrap();
    assert!(a.catalog.in_trash(two));
    // Again after the last step: nothing is left to do.
    assert!(m.trash(&a).unwrap().unwrap().is_empty());
}

#[test]
fn a_folder_becomes_the_shared_one() {
    let (_, mut a, _) = vault();
    let (_, mut b, _) = vault();
    let (ra, rb) = (a.state.root(), b.state.root());
    let top = folder(&mut a, ra, "Trip");
    file(&mut a, top, "one.txt", b"one");
    file(&mut b, rb, "ONE.txt", b"another");
    let mut m = between::plan(&a, &[top], &b, rb, false, true).unwrap();
    while let Some(n) = m.next() {
        turn(&mut m, n, &a, &mut b);
    }
    assert_eq!(read(&b, "/one (2).txt"), b"one");
    assert!(b.catalog.lookup("/Trip").is_none());
    let ops = m.trash(&a).unwrap().unwrap();
    assert_eq!((ops.len(), ops[0].node_id), (1, top));
}

#[test]
fn a_stop_after_any_step_makes_no_second_copy() {
    let (_, mut a, _) = vault();
    let (_, mut b, _) = vault();
    let (ra, rb) = (a.state.root(), b.state.root());
    let top = folder(&mut a, ra, "Trip");
    file(&mut a, top, "one.txt", b"one");
    let mut m = between::plan(&a, &[top], &b, rb, false, false).unwrap();
    while let Some(n) = m.next() {
        // The copy is written and the note of it is lost.
        let before = kept(&m);
        turn(&mut m, n, &a, &mut b);
        m = before;
        assert!(between::is_there(&a, &b, &m.items[n]).unwrap());
        let head = b.head();
        turn(&mut m, n, &a, &mut b);
        assert_eq!(b.head(), head, "nothing was written again");
    }
    let files = b.catalog.nodes.values();
    let files = files.filter(|n| n.kind == NodeKind::File && !n.is_system());
    assert_eq!(files.count(), 1);
}

#[test]
fn what_changes_at_the_source_is_copied_before_it_goes() {
    let (_, mut a, _) = vault();
    let (_, mut b, _) = vault();
    let (ra, rb) = (a.state.root(), b.state.root());
    let top = folder(&mut a, ra, "Trip");
    let one = file(&mut a, top, "one.txt", b"one");
    let mut m = between::plan(&a, &[top], &b, rb, false, false).unwrap();
    while let Some(n) = m.next() {
        turn(&mut m, n, &a, &mut b);
    }
    // A newer version and a new file came meanwhile.
    let staged = a.stage_bytes(b"one, better", 2, "one.txt").unwrap();
    let mut op =
        drive_archive::model::Operation::new(drive_archive::model::OpKind::AddVersion, one);
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    a.commit(vec![op], &[staged]).unwrap();
    file(&mut a, top, "late.txt", b"late");
    assert!(m.trash(&a).unwrap().is_none());
    assert_eq!(m.look(&a).unwrap(), Left::More);
    while let Some(n) = m.next() {
        turn(&mut m, n, &a, &mut b);
    }
    assert_eq!(read(&b, "/Trip/one.txt"), b"one, better");
    assert_eq!(read(&b, "/Trip/late.txt"), b"late");
    assert_eq!(m.trash(&a).unwrap().unwrap().len(), 1);
}

#[test]
fn a_move_stops_when_a_copy_was_removed_or_damaged() {
    let (_, mut a, _) = vault();
    let (sb, mut b, _) = vault();
    let (ra, rb) = (a.state.root(), b.state.root());
    let one = file(&mut a, ra, "one.txt", b"one");
    let mut m = between::plan(&a, &[one], &b, rb, true, false).unwrap();
    turn(&mut m, 0, &a, &mut b);
    // Only a copy: the source stays.
    assert!(m.trash(&a).unwrap().unwrap().is_empty());

    let copy = m.items[0].copy;
    // Storage answers other bytes than those that were uploaded.
    let entry = b.catalog.nodes[&copy].current_version().unwrap();
    let manifest = b.archive.version_manifest(entry, &b.history).unwrap();
    let segment = manifest.manifest.segments[0].object_id;
    let key = drive_archive::layout::object_key(&b.state.vault(), &segment);
    let mut objects = sb.memory.objects();
    *objects.get_mut(&key).unwrap().last_mut().unwrap() ^= 1;
    let damaged = Shared::new();
    damaged.memory.load(objects).unwrap();
    let bad = open(&damaged, b.state.clone());
    assert!(between::verify(&a, &bad, &m.items[0]).is_err());

    view(&mut b, "trashItem", json!({"id": copy.hex()})).unwrap();
    let staged = between::stage(&a, &b, &m.items[0]).unwrap();
    let e = between::add(&b, &m.items[0], Some(&staged)).unwrap_err();
    assert!(e.message.contains("someone removed"), "{e}");
    assert!(between::plan(&a, &[Id::random()], &b, rb, false, false).is_err());
    assert!(between::plan(&a, &[one], &b, copy, false, false).is_err());
}
