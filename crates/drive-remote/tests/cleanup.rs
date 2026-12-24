//! What the daily cleanup takes from the trash by itself.

use std::cell::Cell;
use std::sync::Arc;

use drive_archive::model::{OpKind, Operation};
use drive_archive::Id;
use drive_client::{create_vault, MemoryStore, Session};
use drive_remote::cleanup::{Age, Trigger};

const DAY: u64 = 86400;
const START: u64 = 1_800_000_000;
const OWNER: Trigger = Trigger::Owner { expire_trash: true };

thread_local!(static NOW: Cell<u64> = const { Cell::new(START) });

fn clock() -> u64 {
    NOW.get()
}

fn false_clock() -> u64 {
    NOW.get() - 400 * DAY
}

fn folder(s: &mut Session, name: &str) -> Id {
    let id = Id::random();
    let mut op = Operation::new(OpKind::CreateFolder, id);
    op.parent_id = Some(s.state.root());
    op.name = Some(name.as_bytes().to_vec());
    s.commit(vec![op], &[]).unwrap();
    id
}

fn trash(s: &mut Session, id: Id) {
    s.commit(vec![Operation::new(OpKind::Trash, id)], &[])
        .unwrap();
}

/// The vault as the owner device opens it on this day.
fn opened(store: &MemoryStore, s: &Session, day: u64) -> Session {
    NOW.set(START + day * DAY);
    Session::open(Arc::new(store.clone()), s.state.clone(), clock).unwrap()
}

#[test]
fn a_false_date_does_not_empty_the_trash_early() {
    let store = MemoryStore::new("memory");
    let made = create_vault(&store, "first device", clock).unwrap();
    let mut s = Session::open(Arc::new(store.clone()), made.state, clock).unwrap();
    let id = folder(&mut s, "kept");

    // The storage holds a revision with a date of last year.
    s.clock = false_clock;
    trash(&mut s, id);
    let s = opened(&store, &s, 1);
    assert!(Trigger::Daily.expired(&s, &Age::default()).is_empty());
    assert!(OWNER.expired(&s, &Age::default()).is_empty());

    // It goes when its days are over, counted from the revision before.
    let s = opened(&store, &s, 29);
    assert!(OWNER.expired(&s, &Age::default()).is_empty());
    let s = opened(&store, &s, 31);
    assert_eq!(Trigger::Daily.expired(&s, &Age::default()), [id]);
}

/// When nothing was written for long, the chain has no later date either.
#[test]
fn an_item_that_the_device_never_saw_in_the_trash_waits() {
    let store = MemoryStore::new("memory");
    let made = create_vault(&store, "first device", clock).unwrap();
    let mut s = Session::open(Arc::new(store.clone()), made.state, clock).unwrap();
    let id = folder(&mut s, "kept");
    let before = opened(&store, &s, 1);

    NOW.set(START + 100 * DAY);
    s.clock = false_clock;
    trash(&mut s, id);
    let s = opened(&store, &before, 100);
    assert_eq!(OWNER.expired(&s, &Age::default()), [id], "the owner may");
    assert!(Trigger::Daily.expired(&s, &Age::default()).is_empty());
    // Opened again soon, also over midnight, it still waits.
    NOW.set(NOW.get() + DAY - 1);
    let s = Session::open(Arc::new(store.clone()), s.state.clone(), clock).unwrap();
    assert!(Trigger::Daily.expired(&s, &Age::default()).is_empty());
    let s = opened(&store, &s, 101);
    assert_eq!(Trigger::Daily.expired(&s, &Age::default()), [id]);
}

/// A state from before has no such memory, and gets one.
#[test]
fn a_state_of_an_older_client_waits_one_day() {
    let store = MemoryStore::new("memory");
    let made = create_vault(&store, "first device", clock).unwrap();
    let mut s = Session::open(Arc::new(store.clone()), made.state, clock).unwrap();
    let id = folder(&mut s, "old");
    trash(&mut s, id);
    s.state.seen_heads.clear();
    let s = opened(&store, &s, 50);
    assert!(Trigger::Daily.expired(&s, &Age::default()).is_empty());
    let s = opened(&store, &s, 51);
    assert_eq!(Trigger::Daily.expired(&s, &Age::default()), [id]);
    // A clock that went far ahead and came back does not stop the cleanup.
    let s = opened(&store, &s, 9000);
    let s = opened(&store, &s, 52);
    let s = opened(&store, &s, 53);
    assert_eq!(Trigger::Daily.expired(&s, &Age::default()), [id]);
}
