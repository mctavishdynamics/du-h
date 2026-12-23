//! Access epochs: what a removed device can still open, what the others keep,
//! and how a second owner device takes over.

mod common;

use std::sync::Arc;

use common::*;
use drive_archive::model::{caps, AuthorityChange, Grant, SignedAuthority};
use drive_archive::Id;
use drive_client::pairing::{complete_pairing, PairingKeys, PAIRABLE};
use drive_client::recovery::{open_clean, read_version};
use drive_client::*;

fn current(s: &Session, path: &str) -> Vec<u8> {
    let id = s.catalog.lookup(path).unwrap_or_else(|| panic!("{path}"));
    s.read_version(s.catalog.nodes[&id].current_version().unwrap())
        .unwrap()
}

/// Whether any key that the state holds opens the revision or the manifest
/// of a version, straight from the storage.
fn opens(state: &drive_client::state::DeviceState, s: &Session, revision: u64) -> bool {
    let keys = state.keys().unwrap();
    let mut held = vec![&keys.device_unwrap, &keys.scope_access, &keys.catalog];
    held.extend(keys.earlier.iter().flat_map(|e| [&e.1, &e.2]));
    let digest = s
        .history
        .chain
        .iter()
        .map(|&i| &s.history.nodes[i])
        .find(|n| n.number == revision)
        .unwrap()
        .digest;
    let r = &s.archive.revisions[&digest].revision;
    let body = drive_archive::crypto::open(&r.body, &held, 1 << 26).is_ok();
    let catalog = r
        .catalog_keys
        .iter()
        .any(|k| held.iter().any(|h| k.envelope.unwrap(h).is_ok()));
    let version = r.manifest_digests.iter().any(|d| {
        let m = &s.archive.manifests[d].manifest;
        m.key_envelopes
            .iter()
            .any(|e| held.iter().any(|h| e.unwrap(h).is_ok()))
    });
    body || catalog || version
}

#[test]
fn a_revoked_device_cannot_open_later_revisions() {
    let (store, mut a, kit) = vault();
    let root = a.state.root();
    file(&mut a, root, "before.txt", b"old secret");
    let (lost, kept) = (PairingKeys::generate(), PairingKeys::generate());
    let lost_state = pair(&store, &mut a, &lost, PAIRABLE);
    let kept_state = pair(&store, &mut a, &kept, PAIRABLE);
    let mut b = open(&store, kept_state.clone());
    assert_eq!(
        current(&open(&store, lost_state.clone()), "/before.txt"),
        b"old secret"
    );
    let at = a.head().0;
    assert!(opens(&lost_state, &a, at));

    a.revoke_device(lost.device_id).unwrap();
    assert_eq!((a.head().0, a.state.access_epoch), (at + 1, 2));
    file(&mut a, root, "after.txt", b"new secret");
    for n in at + 1..=a.head().0 {
        assert!(!opens(&lost_state, &a, n), "revision {n}");
    }
    // It has the raw storage and every envelope that the service holds.
    let e = Session::open(Arc::new(store.clone()), lost_state, clock)
        .err()
        .unwrap();
    assert!(e.message.contains("did not receive the keys"), "{e}");
    assert!(!e.message.contains("after.txt"));

    // The other device goes on, from its running session and from its old
    // state, and writes for the new epoch.
    b.reload().unwrap();
    assert_eq!(current(&b, "/after.txt"), b"new secret");
    file(&mut b, root, "b.txt", b"from b");
    let again = open(&store, kept_state);
    assert_eq!(current(&again, "/before.txt"), b"old secret");
    assert_eq!(current(&again, "/b.txt"), b"from b");
    a.reload().unwrap();
    assert_eq!(current(&a, "/b.txt"), b"from b");

    // A device that joins now reads the files of both epochs, and so does
    // the first kit.
    let third = PairingKeys::generate();
    let state = pair(&store, &mut a, &third, PAIRABLE);
    assert_eq!(state.epochs().len(), 2);
    let c = open(&store, state);
    let r = open_clean(kit, vec![store.source().unwrap()]).unwrap();
    for (path, data) in [
        ("/before.txt", &b"old secret"[..]),
        ("/after.txt", b"new secret"),
    ] {
        assert_eq!(current(&c, path), data);
        let id = r.catalog.lookup(path).unwrap();
        let v = r.catalog.nodes[&id].current_version().unwrap().clone();
        assert_eq!(read_version(&r, &v).unwrap(), data);
    }
    // The state that is saved now opens alone, without any envelope.
    let sealed = a.state.seal("x".to_string().into(), Some(2));
    let saved = state::DeviceState::unseal(&sealed, "x".to_string().into()).unwrap();
    assert_eq!(
        current(&open(&store.copy(), saved), "/after.txt"),
        b"new secret"
    );
}

#[test]
fn a_state_of_an_older_client_opens_as_one_epoch() {
    let (store, mut a, _) = vault();
    let root = a.state.root();
    file(&mut a, root, "a.txt", b"a");
    let mut json = serde_json::to_value(&a.state).unwrap();
    let map = json.as_object_mut().unwrap();
    for new in ["earlier_epochs", "recovery_change", "continuations"] {
        map.remove(new);
    }
    assert_eq!(map.len(), 21, "the fields of the first version");
    let old: state::DeviceState = serde_json::from_value(json).unwrap();
    assert_eq!(current(&open(&store, old), "/a.txt"), b"a");
}

#[test]
fn envelopes_that_the_service_forges_or_withholds_give_nothing() {
    let (store, mut a, _) = vault();
    let kept = PairingKeys::generate();
    let state = pair(&store, &mut a, &kept, PAIRABLE);
    let gone = PairingKeys::generate();
    pair(&store, &mut a, &gone, PAIRABLE);
    a.revoke_device(gone.device_id).unwrap();
    // A copy without envelopes, then with one that names a key of someone
    // else for the new epoch.
    let bare = store.copy();
    let refused = |s: &common::Shared| {
        let e = Session::open(Arc::new(s.clone()), state.clone(), clock)
            .err()
            .unwrap();
        assert!(e.message.contains("did not receive the keys"), "{e}");
    };
    refused(&bare);
    let forged = epochs::DeviceKeys {
        scope: vec![(2, drive_archive::crypto::Identity::generate())],
        owner: Some(drive_archive::crypto::SigningKey::generate()),
    };
    let envelope = GrantEnvelope {
        grant_id: Id::parse_hex(&state.grant_id).unwrap(),
        access_epoch: 2,
        envelope: forged.seal(&kept.unwrap.recipient()),
    };
    bare.put_envelopes(a.state.vault(), &[envelope]).unwrap();
    refused(&bare);
    // The owner sends the keys again.
    let mut owner = open(&bare, a.state.clone());
    owner.reload().unwrap();
    assert_eq!(owner.send_keys().unwrap(), 2);
    let s = open(&bare, state.clone());
    assert!(s.keys.owner.is_none());
    assert_eq!(s.state.access_epoch, 2);
}

#[test]
fn a_second_owner_device_takes_over_from_a_lost_one() {
    let (store, mut a, kit) = vault();
    let root = a.state.root();
    let f = file(&mut a, root, "a.txt", b"a");
    assert_eq!(a.owner_devices().len(), 1);

    // Without the choice a device gets no owner key.
    let plain = PairingKeys::generate();
    let mut p = open(&store, pair(&store, &mut a, &plain, PAIRABLE));
    assert!(p.keys.owner.is_none() && p.state.owner_seed.is_empty());
    assert!(p.revoke_device(a.state.device()).is_err());

    let second = PairingKeys::generate();
    let mut b = open(&store, pair(&store, &mut a, &second, caps::ALL));
    assert_eq!(b.owner_devices().len(), 2);
    let stolen = a.state.clone();
    let mut thief = open(&store, stolen.clone());
    b.revoke_device(a.state.device()).unwrap();
    assert_eq!(b.owner_devices(), [second.device_id]);

    // The removed owner still has the first owner key. It cannot enrol a
    // device of its own with it, although that device signs the revision.
    let own = drive_archive::crypto::SigningKey::generate();
    let device = Id::random();
    let old = thief.keys.owner.take().unwrap();
    let grant = AuthorityChange::Grant(Grant {
        vault_id: b.state.vault(),
        grant_id: Id::random(),
        device_id: device,
        device_signing_key: own.public(),
        device_unwrap_recipient: plain.unwrap_recipient(),
        scope_id: b.state.scope(),
        capabilities: caps::ALL,
        access_epoch: 2,
        expiry_revision: 0,
        expiry_time: 0,
        label: Vec::new(),
    });
    let (number, digest) = b.head();
    let bytes = b.sign_revision(number, digest, Vec::new(), &[], None, &own, device);
    let mut rev = drive_archive::model::Revision::open(&bytes)
        .unwrap()
        .revision;
    rev.authority = vec![SignedAuthority::sign(grant, &old)];
    let forged = store.copy();
    let key = drive_archive::layout::new_record_key(&b.state.vault());
    forged.put(&key, &rev.seal(&own)).unwrap();
    let mut other = open(&forged, b.state.clone());
    other.reload().unwrap();
    assert_eq!(
        other.head(),
        b.head(),
        "the forged revision counts for nothing"
    );

    // The second device administers alone: it pairs a third, purges, and
    // the first kit still opens everything.
    let third = PairingKeys::generate();
    let mut c = open(&store, pair(&store, &mut b, &third, caps::ALL));
    let id = serde_json::json!({ "id": f.hex() });
    view(&mut c, "trashItem", id.clone()).unwrap();
    view(&mut c, "purgeItem", id).unwrap();
    let r = open_clean(kit, vec![store.source().unwrap()]).unwrap();
    assert!(r.catalog.nodes[&f].purged);
    assert!(Session::open(Arc::new(store.clone()), stolen, clock).is_err());
}

#[test]
fn an_enrolled_device_becomes_an_owner_device() {
    let (store, mut a, _) = vault();
    let keys = PairingKeys::generate();
    let mut b = open(&store, pair(&store, &mut a, &keys, PAIRABLE));
    let approval = approve(&mut a, &PairingKeys::of(&b.state).unwrap(), caps::ALL);
    // The service delivers the envelope of the approval.
    let e = GrantEnvelope {
        grant_id: approval.grant_id,
        access_epoch: approval.access_epoch,
        envelope: approval.envelope,
    };
    b.reload().unwrap();
    assert!(b.keys.owner.is_none(), "a grant alone gives no key");
    store.put_envelopes(b.state.vault(), &[e]).unwrap();
    b.reload().unwrap();
    assert!(b.keys.owner.is_some());
    // Both grants go when it is removed.
    a.reload().unwrap();
    assert_eq!(a.revoke_device(keys.device_id).unwrap(), 2);
}

#[test]
fn keys_that_change_during_a_pairing_still_arrive() {
    let (store, mut a, _) = vault();
    let gone = PairingKeys::generate();
    pair(&store, &mut a, &gone, PAIRABLE);
    let late = PairingKeys::generate();
    let approval = approve(&mut a, &late, PAIRABLE);
    a.revoke_device(gone.device_id).unwrap();
    let complete = |store: &Shared| {
        complete_pairing(
            Arc::new(store.clone()),
            &late,
            a.trust_anchor().unwrap(),
            a.state.vault(),
            approval.grant_id,
            &approval.envelope,
            "late",
            clock,
        )
    };
    assert_eq!(complete(&store).unwrap().access_epoch, 2);
    let e = complete(&store.copy()).err().unwrap();
    assert!(e.message.contains("not approved by an owner device"), "{e}");
}
