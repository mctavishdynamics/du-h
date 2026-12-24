//! The replacement of the recovery key, interrupted and resumed, with and
//! without the old kit.

mod common;

use common::*;
use drive_archive::kit::{Kit, KitFile};
use drive_archive::model::caps;
use drive_archive::recover::{self, Options};
use drive_client::pairing::PairingKeys;
use drive_client::recovery::{open_clean, read_version};
use drive_client::state::RecoveryStatus;
use drive_client::*;

/// The kit as the owner saved it: every reader gets it from the file.
fn saved(kit: &Kit) -> String {
    kit.render(None, None)
}

fn reopened(text: &str) -> Kit {
    match Kit::parse(text).unwrap() {
        KitFile::Open(k) => k,
        KitFile::Protected(_) => panic!("protected"),
    }
}

fn restores(store: &Shared, kit: &str, files: &[(&str, &[u8])]) {
    let r = open_clean(reopened(kit), vec![store.source().unwrap()]).unwrap();
    for (path, data) in files {
        let id = r.catalog.lookup(path).unwrap_or_else(|| panic!("{path}"));
        let v = r.catalog.nodes[&id].current_version().unwrap().clone();
        assert_eq!(read_version(&r, &v).unwrap(), *data, "{path}");
    }
}

#[test]
fn a_new_recovery_key_opens_everything_and_the_old_one_nothing_new() {
    let (store, mut a, old) = vault();
    let old = saved(&old);
    let root = a.state.root();
    let (one, two) = (b"first".as_slice(), b"second".as_slice());
    file(&mut a, root, "one.txt", one);
    let gone = PairingKeys::generate();
    pair(&store, &mut a, &gone, caps::READ);
    a.revoke_device(gone.device_id).unwrap();
    file(&mut a, root, "two.txt", two);
    let mut other = open(&store, a.state.clone());

    let kit = saved(&a.begin_recovery_change(vec!["here".into()]).unwrap());
    assert_eq!(
        kit,
        saved(&a.begin_recovery_change(vec!["here".into()]).unwrap())
    );
    // As every new kit, it stands in for a lost bootstrap object.
    assert_eq!(
        reopened(&kit).bootstrap.as_ref(),
        Some(&a.archive.bootstrap_record)
    );
    // Nothing reaches the vault before the owner opened the saved kit.
    let head = a.head();
    assert!(a.continue_recovery_change(10).is_err());
    assert!(a.test_recovery_kit(&reopened(&old)).is_err());
    assert_eq!(a.head(), head);
    a.test_recovery_kit(&reopened(&kit)).unwrap();
    // It stops half-way; the old kit still opens all and stays valid.
    let c = a.continue_recovery_change(1).unwrap();
    assert_eq!((c.epoch, c.covered, c.outstanding), (2, 1, 3));
    assert!(a.finish_recovery_change(None).is_err());
    assert!(a.cancel_recovery_change().is_err());
    a.check_kit(&reopened(&old)).unwrap();
    // Another device writes for both keys once it reads the pin.
    other.reload().unwrap();
    let three = b"third".as_slice();
    file(&mut other, root, "three.txt", three);
    let all = [("/one.txt", one), ("/two.txt", two), ("/three.txt", three)];
    restores(&store, &old, &all);

    // The device starts again from its saved state.
    let sealed = a.state.seal("x".to_string().into(), Some(2));
    drop(a);
    let state = state::DeviceState::unseal(&sealed, "x".to_string().into()).unwrap();
    let mut a = open(&store, state);
    // Covered by themselves: the probe of the kit test and the new file.
    let mut c = a.recovery_coverage().unwrap();
    assert_eq!((c.covered, c.outstanding), (3, 3));
    while c.outstanding > 0 {
        c = a.continue_recovery_change(2).unwrap();
    }
    a.finish_recovery_change(None).unwrap();
    assert!(a.state.recovery_change.is_none());
    assert_eq!(a.state.status, RecoveryStatus::RecoveryReady);
    assert_eq!(a.state.recovery_epoch, 2);

    let four = b"fourth".as_slice();
    file(&mut a, root, "NEW-NAME.txt", four);
    other.reload().unwrap();
    file(&mut other, root, "five.txt", b"fifth");
    let mut every = all.to_vec();
    every.extend([("/NEW-NAME.txt", four), ("/five.txt", b"fifth".as_slice())]);
    restores(&store, &kit, &every);
    a.reload().unwrap();
    a.check_kit(&reopened(&kit)).unwrap();
    assert!(a
        .check_kit(&reopened(&old))
        .unwrap_err()
        .message
        .contains("replaced"));

    // The old kit opens what it covered, and neither names nor content
    // that came after it was retired.
    let r = recover::open(
        reopened(&old),
        vec![store.source().unwrap()],
        &Options::default(),
    )
    .map_err(|f| f.items)
    .unwrap();
    assert!(!r.findings.items.is_empty());
    assert!(r.catalog.lookup("/three.txt").is_some());
    assert!(r.catalog.lookup("/NEW-NAME.txt").is_none());
    for m in r.archive.manifests.values() {
        let late = m.manifest.access_epoch == a.state.access_epoch;
        assert_eq!(r.archive.version_key(m, &r.keyring).is_err(), late);
    }

    // A second replacement works on top of the first.
    let third = saved(&a.begin_recovery_change(vec![]).unwrap());
    a.test_recovery_kit(&reopened(&third)).unwrap();
    while a.continue_recovery_change(3).unwrap().outstanding > 0 {}
    a.finish_recovery_change(None).unwrap();
    restores(&store, &third, &every);
}

#[test]
fn another_owner_device_finishes_the_change_with_the_kit() {
    let (store, mut a, _) = vault();
    let root = a.state.root();
    file(&mut a, root, "one.txt", b"first");
    let keys = PairingKeys::generate();
    let mut b = open(&store, pair(&store, &mut a, &keys, caps::ALL));
    let plain = PairingKeys::generate();
    let mut p = open(
        &store,
        pair(&store, &mut a, &plain, caps::READ | caps::CONTRIBUTE),
    );
    assert!(p.begin_recovery_change(vec![]).is_err());

    let kit = saved(&a.begin_recovery_change(vec![]).unwrap());
    a.test_recovery_kit(&reopened(&kit)).unwrap();
    a.continue_recovery_change(0).unwrap();
    // The first device is lost now.
    b.reload().unwrap();
    b.revoke_device(a.state.device()).unwrap();
    assert!(b.finish_recovery_change(None).is_err());
    while b.continue_recovery_change(1).unwrap().outstanding > 0 {}
    let foreign = saved(&vault().2);
    assert!(b.finish_recovery_change(Some(reopened(&foreign))).is_err());
    assert_eq!(b.recovery.len(), 2);
    b.finish_recovery_change(Some(reopened(&kit))).unwrap();
    assert_eq!(b.recovery.len(), 1);
    restores(&store, &kit, &[("/one.txt", b"first")]);
}

#[test]
fn an_envelope_with_a_wrong_key_is_made_again() {
    let (store, mut a, _) = vault();
    let root = a.state.root();
    let f = file(&mut a, root, "one.txt", b"first");
    let kit = saved(&a.begin_recovery_change(vec![]).unwrap());
    a.test_recovery_kit(&reopened(&kit)).unwrap();
    a.continue_recovery_change(0).unwrap();
    // A supplementary envelope for the file that holds another key.
    let v = a.catalog.nodes[&f]
        .current_version()
        .unwrap()
        .manifest_digest;
    let wrong = drive_archive::model::KeyEnvelopeRecord {
        vault_id: a.state.vault(),
        owner_digest: v,
        envelope: drive_archive::model::Envelope::wrap(
            &drive_archive::crypto::Identity::generate(),
            drive_archive::model::RecipientKind::Recovery,
            2,
            &reopened(&kit).recovery_identity.recipient(),
        ),
        signer_device: a.state.device(),
    };
    store
        .publish_record(a.state.vault(), &wrong.seal(&a.keys.device))
        .unwrap();
    while a.continue_recovery_change(5).unwrap().outstanding > 0 {}
    a.finish_recovery_change(None).unwrap();
    restores(&store, &kit, &[("/one.txt", b"first")]);
}

#[test]
fn envelopes_of_a_device_that_is_no_owner_cover_nothing() {
    let (store, mut a, _) = vault();
    let root = a.state.root();
    file(&mut a, root, "one.txt", b"first");
    let keys = PairingKeys::generate();
    let state = pair(&store, &mut a, &keys, caps::READ | caps::CONTRIBUTE);
    let thief = open(&store, state);
    a.reload().unwrap();
    let kit = saved(&a.begin_recovery_change(vec![]).unwrap());
    a.test_recovery_kit(&reopened(&kit)).unwrap();
    let before = a.continue_recovery_change(0).unwrap().outstanding;
    for owner_digest in a.archive.manifests.keys().chain(a.archive.revisions.keys()) {
        let false_one = drive_archive::model::KeyEnvelopeRecord {
            vault_id: a.state.vault(),
            owner_digest: *owner_digest,
            envelope: drive_archive::model::Envelope::wrap(
                &drive_archive::crypto::Identity::generate(),
                drive_archive::model::RecipientKind::Recovery,
                2,
                &reopened(&kit).recovery_identity.recipient(),
            ),
            // It can also claim to be the owner device.
            signer_device: a.state.device(),
        };
        let bytes = false_one.seal(&thief.keys.device);
        store.publish_record(a.state.vault(), &bytes).unwrap();
    }
    a.reload().unwrap();
    assert_eq!(a.recovery_coverage().unwrap().outstanding, before);
    while a.continue_recovery_change(5).unwrap().outstanding > 0 {}
    a.finish_recovery_change(None).unwrap();
    assert_eq!(a.recovery.len(), 1);
    restores(&store, &kit, &[("/one.txt", b"first")]);
}

#[test]
fn a_change_that_another_owner_device_overtook_can_be_forgotten() {
    // The other device has the same number, or a later one.
    for later in [false, true] {
        let (store, mut a, _) = vault();
        let keys = PairingKeys::generate();
        let mut b = open(&store, pair(&store, &mut a, &keys, caps::ALL));
        a.reload().unwrap();
        let mine = a.begin_recovery_change(vec![]).unwrap();
        a.test_recovery_kit(&mine).unwrap();
        if later {
            a.continue_recovery_change(50).unwrap();
            b.reload().unwrap();
        }
        let theirs = b.begin_recovery_change(vec![]).unwrap();
        b.test_recovery_kit(&theirs).unwrap();
        while b.continue_recovery_change(50).unwrap().outstanding > 0 {}
        b.finish_recovery_change(None).unwrap();
        a.reload().unwrap();
        assert_eq!(a.recovery_overview().unwrap()["step"], "replaced");
        let e = a.continue_recovery_change(50).unwrap_err();
        assert!(e.message.contains("destroy it"), "{e}");
        assert!(a.finish_recovery_change(None).is_err());
        a.cancel_recovery_change().unwrap();
        assert_eq!(a.recovery_overview().unwrap()["step"], "none");

        let next = saved(&a.begin_recovery_change(vec![]).unwrap());
        a.test_recovery_kit(&reopened(&next)).unwrap();
        while a.continue_recovery_change(50).unwrap().outstanding > 0 {}
        a.finish_recovery_change(None).unwrap();
        restores(&store, &next, &[]);
    }
}

#[test]
fn a_version_staged_before_a_key_change_is_wrapped_again() {
    let (store, mut a, _) = vault();
    let root = a.state.root();
    let gone = PairingKeys::generate();
    let removed = pair(&store, &mut a, &gone, caps::READ);
    let key = drive_archive::crypto::Identity::generate();
    let sealed = seal_segment(&key, b"new secret");
    let mut hasher = SourceHasher::new(a.window_bytes);
    hasher.update(b"new secret");
    let version_id = drive_archive::Id::random();
    let (reference, secret) = (sealed.reference.clone(), sealed.secret);
    let (bytes, digest) = a
        .build_manifest(
            &key,
            version_id,
            vec![sealed.reference],
            vec![secret],
            hasher.finish(),
            1,
            "f.txt",
        )
        .unwrap();
    let vault = a.state.vault();
    let object = drive_archive::layout::object_key(&vault, &reference.object_id);
    store.put(&object, &sealed.object).unwrap();
    let commit = |s: &mut Session, bytes: &[u8], manifest_digest, keys| {
        let at = drive_archive::layout::new_record_key(&s.state.vault());
        store.put(&at, bytes).unwrap();
        let mut op = drive_archive::model::Operation::new(
            drive_archive::model::OpKind::CreateFile,
            drive_archive::Id::random(),
        );
        op.parent_id = Some(root);
        op.name = Some(b"f.txt".to_vec());
        op.version_id = Some(version_id);
        op.manifest_digest = Some(manifest_digest);
        let staged = StagedVersion {
            version_id,
            manifest_digest,
            keys,
        };
        s.commit(vec![op], &[staged])
    };

    // The keys change twice: a device is removed, and the kit replaced.
    let before = a.key_mark();
    a.revoke_device(gone.device_id).unwrap();
    let kit = saved(&a.begin_recovery_change(vec![]).unwrap());
    a.test_recovery_kit(&reopened(&kit)).unwrap();
    while a.continue_recovery_change(5).unwrap().outstanding > 0 {}
    a.finish_recovery_change(None).unwrap();
    let head = a.head();
    let e = commit(&mut a, &bytes, digest, before).unwrap_err();
    assert!(e.message.contains("staleKeys"), "{e}");
    assert_eq!(a.head(), head);

    let (again, digest) = a.rewrap(&bytes, &key).unwrap();
    let mark = a.key_mark();
    commit(&mut a, &again, digest, mark).unwrap();
    restores(&store, &kit, &[("/f.txt", b"new secret")]);
    let m = &a.archive.manifests[&digest].manifest;
    let old = removed.keys().unwrap().scope_access;
    assert!(m.key_envelopes.iter().all(|e| e.unwrap(&old).is_err()));
}
