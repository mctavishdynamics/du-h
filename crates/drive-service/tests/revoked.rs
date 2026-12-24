//! What a removed device still reads (Revocation), the envelopes of a new
//! access epoch for the devices that stay (DeviceProtocol), and the key
//! envelope records of a vault (CatalogProtocol). Needs
//! DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::collections::HashMap;
use std::fs;
use std::time::{Duration, Instant};

use common::*;
use drive_archive::crypto::{Identity, SigningKey};
use drive_archive::history::{verify, BranchSelector};
use drive_archive::model::{
    caps, Bootstrap, Envelope, KeyEnvelopeRecord, RecipientKind, Revision, RevisionBody,
};
use drive_archive::{layout, Digest, Id};
use drive_client::{Session, Store};
use drive_protocol as wire;
use drive_remote::{Failure, RemoteStore};

fn denied<T: std::fmt::Debug>(r: Result<T, Failure>) {
    assert_eq!(problem_code(r), "grantDenied");
}

#[test]
fn a_removed_device_reads_the_history_up_to_its_removal_and_nothing_else() {
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    add_file(&mut owner, "a.txt", b"before");
    let (keys, member) = pair(&w, &mut owner, caps::READ | caps::CONTRIBUTE);
    let (other_keys, _) = pair(&w, &mut owner, caps::CONTRIBUTE);
    let node = owner.resolve("/a.txt").unwrap();
    let v = owner.catalog.nodes[&node].versions[0].clone();
    assert!(member.source_of(vault).is_ok());

    owner.revoke_device(keys.device_id).unwrap();
    let at = owner.head().0;
    owner.revoke_device(other_keys.device_id).unwrap();
    owner.mkdir("/After").unwrap();

    // The history that it gets proves the removal by its signatures.
    let source = member.history_of(vault).unwrap();
    let bootstrap = source
        .get(&layout::bootstrap_key(&vault), 1 << 20)
        .unwrap()
        .unwrap();
    let (bootstrap, digest) = Bootstrap::open(&bootstrap).unwrap();
    let mut revisions = HashMap::new();
    for key in source.list(&layout::records_prefix(&vault)).unwrap() {
        let r = Revision::open(&source.get(&key, 1 << 24).unwrap().unwrap()).unwrap();
        revisions.insert(r.digest, r);
    }
    assert_eq!(revisions.len() as u64, at);
    let h = verify(&bootstrap, digest, &revisions, &BranchSelector::None);
    assert_eq!(h.head_number(), at);
    let grants = &h.head().unwrap().state.grants;
    let mine = grants
        .values()
        .find(|g| g.grant.device_id == keys.device_id)
        .unwrap();
    assert_eq!(mine.revoked_at, Some(at));

    let path = |rest: &str| RemoteStore::path(&format!("/vaults/{vault}{rest}"));
    let page: wire::RevisionsPage = member
        .send("GET", &path(&format!("/revisions?from={at}&limit=1")), &[])
        .unwrap();
    assert_eq!((page.revisions.len(), page.next), (1, None));
    assert_eq!(page.revoked_at, Some(at));
    let page: wire::RevisionsPage = member
        .send("GET", &path(&format!("/revisions?from={}", at + 1)), &[])
        .unwrap();
    assert!(page.revisions.is_empty() && page.next.is_none());

    // Nothing else.
    let records = |r: &wire::RecordsRequest| {
        let body = serde_json::to_vec(r).unwrap();
        member.send::<wire::Records>("POST", &path("/records"), &body)
    };
    denied(records(&wire::RecordsRequest {
        bootstrap: true,
        manifests: vec![v.manifest_digest.hex()],
        ..Default::default()
    }));
    denied(records(&wire::RecordsRequest {
        envelopes: vec![v.manifest_digest.hex()],
        ..Default::default()
    }));
    denied(member.send::<wire::Head>("GET", &path("/head"), &[]));
    denied(member.send::<wire::Coverage>("GET", &path("/coverage"), &[]));
    denied(member.send::<wire::Envelopes>("GET", &path("/envelopes"), &[]));
    denied(member.send::<wire::KeyEnvelopes>("GET", &path("/key-envelopes"), &[]));
    let object = Id::random();
    denied(member.send::<wire::Records>(
        "GET",
        &RemoteStore::object_path(vault, v.version_id, object),
        &[],
    ));
    let head = owner.head();
    let e = member.reserve(vault, head.0, head.1, &[]).err().unwrap();
    assert!(e.message.contains("grantDenied"), "{}", e.message);
    // A whole read says that it is refused, instead of an old vault.
    let e = member.source_of(vault).err().unwrap();
    assert!(e.message.contains("grantDenied"), "{}", e.message);

    // Another key for the same device, a device that could never read, and
    // another account learn nothing.
    let forged = w.store("owner").with_device(keys.device_id, &[7; 32]);
    let revisions = path("/revisions");
    let read = |s: &RemoteStore| s.send::<wire::RevisionsPage>("GET", &revisions, &[]);
    assert_eq!(problem_code(read(&forged)), "unauthorized");
    let blind = w
        .store("owner")
        .with_device(other_keys.device_id, &other_keys.signing.seed());
    denied(read(&blind));
    let stranger = w
        .store("intruder")
        .with_device(keys.device_id, &keys.signing.seed());
    assert_eq!(problem_code(read(&stranger)), "notFound");
}

/// Something that looks like an age envelope to the service.
fn opaque(of: usize, mark: &str) -> Vec<u8> {
    let mut e = format!("age-encryption.org/v1\n{mark}").into_bytes();
    e.resize(of.max(e.len()), b'x');
    e
}

fn commit_epoch(s: &Session, dev: &RemoteStore, epoch: u64) -> drive_remote::Result<()> {
    let head = dev.head(s.state.vault())?.visible.unwrap();
    let on = Digest::parse_hex(&head.digest)?;
    let r = dev.reserve(s.state.vault(), head.number, on, &[])?;
    let body = RevisionBody {
        operations: vec![],
        storage_roots: vec![],
    };
    let sealed = Revision {
        vault_id: s.state.vault(),
        revision_id: Id::random(),
        number: head.number + 1,
        predecessor: on,
        operation_ids: vec![r.operation_id],
        reservation_id: r.reservation_id,
        signer_device: s.state.device(),
        scope_id: s.state.scope(),
        access_epoch: epoch,
        recovery_epoch: s.state.recovery_epoch,
        manifest_digests: vec![],
        authority: vec![],
        catalog_keys: vec![],
        continuation: None,
        created_at: clock(),
        body: drive_archive::crypto::seal(&body.encode(), &[&s.keys.catalog.recipient()]),
    }
    .seal(&s.keys.device);
    dev.publish(s.state.vault(), &r, &sealed)
}

#[test]
fn envelopes_of_a_new_epoch_are_added_and_never_replaced() {
    let Some(mut w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    let (stays, member) = pair(&w, &mut owner, caps::READ | caps::CONTRIBUTE);
    let (goes, removed) = pair(&w, &mut owner, caps::READ);
    let dev = device_store(&w, &owner);
    let grant_of = |device: Id| {
        let grants = &owner.history.head().unwrap().state.grants;
        *grants
            .iter()
            .find(|(_, g)| g.grant.device_id == device)
            .unwrap()
            .0
    };
    let (mine, theirs, lost) = (
        grant_of(owner.state.device()),
        grant_of(stays.device_id),
        grant_of(goes.device_id),
    );

    // Two answers of a commit were lost: three sets of keys for epoch 2, one
    // of them sent twice. All are kept, after the one of the pairing.
    let first = opaque(64 * 1024, "first");
    for e in [&first, &opaque(0, "second"), &opaque(0, "third"), &first] {
        dev.put_envelopes(vault, &[(theirs, 2, e.clone()), (mine, 2, e.clone())])
            .unwrap();
    }
    dev.put_envelopes(
        vault,
        &[(theirs, 1, opaque(0, "again")), (lost, 2, first.clone())],
    )
    .unwrap();
    let got = member.envelopes(vault).unwrap();
    let epochs: Vec<u64> = got.iter().map(|e| e.access_epoch).collect();
    assert_eq!(epochs, [1, 1, 2, 2, 2]);
    assert!(got.iter().all(|e| e.grant_id == theirs.hex()));
    assert_eq!(got[2].envelope, first);
    assert_eq!(got[4].envelope, opaque(0, "third"));
    assert_eq!(dev.envelopes(vault).unwrap().len(), 3);

    // Another start keeps them.
    w.service.restart("");
    assert_eq!(member.envelopes(vault).unwrap().len(), 5);

    // The bound per grant and epoch refuses, and keeps what is there.
    let many: Vec<_> = (1..1024)
        .map(|i| (lost, 2, opaque(0, &format!("number {i}"))))
        .collect();
    for part in many.chunks(500) {
        dev.put_envelopes(vault, part).unwrap();
    }
    let refused = |store: &RemoteStore, e: (Id, u64, Vec<u8>), why: &str| {
        let r = store.put_envelopes(vault, &[e]).unwrap_err();
        assert!(r.message.contains(why), "{why}: {}", r.message);
    };
    refused(&dev, (lost, 2, opaque(0, "one more")), "tooManyEnvelopes");
    dev.put_envelopes(vault, &[(lost, 2, first.clone())])
        .expect("a repeat still succeeds");
    assert_eq!(removed.envelopes(vault).unwrap().len(), 1025);
    assert_eq!(member.envelopes(vault).unwrap().len(), 5);

    // Only an owner device, only current grants, only this epoch or the
    // next, and only envelopes.
    refused(&member, (theirs, 2, first.clone()), "grantDenied");
    refused(&dev, (Id::random(), 2, first.clone()), "bindingMismatch");
    refused(&dev, (mine, 0, first.clone()), "epochOutOfRange");
    refused(&dev, (mine, 3, first.clone()), "epochOutOfRange");
    refused(&dev, (mine, 2, b"plain".to_vec()), "age envelope");
    refused(&dev, (mine, 2, opaque(64 * 1024 + 1, "")), "age envelope");
    // One refusal keeps nothing of its request.
    let before = dev.envelopes(vault).unwrap().len();
    let mixed = [(mine, 2, opaque(0, "mixed")), (mine, 9, first.clone())];
    assert!(dev.put_envelopes(vault, &mixed).is_err());
    assert_eq!(dev.envelopes(vault).unwrap().len(), before);

    // A removed device gets none. The others get the keys of epoch 2, which
    // the removal begins, also when earlier tries left some behind.
    owner.revoke_device(goes.device_id).unwrap();
    assert_eq!(member.envelopes(vault).unwrap().len(), 6);
    let e = removed.envelopes(vault).unwrap_err();
    assert!(e.message.contains("grantDenied"), "{}", e.message);
    refused(&dev, (lost, 2, first.clone()), "bindingMismatch");

    // A commit moves the epoch by one at most, and never back.
    let e = commit_epoch(&owner, &dev, 4).unwrap_err();
    assert!(e.message.contains("epochOutOfRange"), "{}", e.message);
    std::thread::sleep(Duration::from_secs(3));
    commit_epoch(&owner, &dev, 3).unwrap();
    commit_epoch(&owner, &dev, 3).unwrap();
    let e = commit_epoch(&owner, &dev, 2).unwrap_err();
    assert!(e.message.contains("epochOutOfRange"), "{}", e.message);
    refused(&dev, (mine, 2, first.clone()), "epochOutOfRange");
    dev.put_envelopes(vault, &[(mine, 4, first)]).unwrap();
}

#[test]
fn key_envelope_records_are_stored_copied_and_served() {
    let tmp = tempfile::tempdir().unwrap();
    let replica = tmp.path().join("replica");
    let extra = format!(
        "[[targets]]\nkind = \"server-local\"\nid = \"replica\"\nroot = \"{}\"\nreplica = true\n",
        replica.display()
    );
    let Some(mut w) = World::with_targets(&extra) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    let (_, member) = pair(&w, &mut owner, caps::READ);
    let dev = device_store(&w, &owner);
    let key = Identity::generate();
    let record = |vault_id: Id, signer: &SigningKey| {
        KeyEnvelopeRecord {
            vault_id,
            owner_digest: owner.head().1,
            envelope: Envelope::wrap(
                &key,
                RecipientKind::ScopeAccess,
                2,
                &owner.keys.scope_access.recipient(),
            ),
            signer_device: owner.state.device(),
        }
        .seal(signer)
    };
    assert!(member.key_envelopes(vault).unwrap().is_empty());
    let mut sent: Vec<Vec<u8>> = (0..3).map(|_| record(vault, &owner.keys.device)).collect();
    let mut stored = Vec::new();
    for r in &sent {
        let s = dev.put_record(vault, r).unwrap();
        assert_eq!((s.kind.as_str(), s.number), ("envelope", owner.head().0));
        assert_eq!(dev.put_record(vault, r).unwrap().key, s.key, "a repeat");
        assert_eq!(&fs::read(w.target.join(&s.key)).unwrap(), r);
        stored.push(s.key);
    }
    let read = |s: &RemoteStore| {
        let mut all = s.key_envelopes(vault).unwrap();
        all.sort();
        all
    };
    sent.sort();
    assert_eq!(read(&member), sent);
    let page: wire::KeyEnvelopes = member
        .send(
            "GET",
            &RemoteStore::path(&format!("/vaults/{vault}/key-envelopes?limit=2")),
            &[],
        )
        .unwrap();
    assert_eq!(page.digests.len(), 2);
    assert_eq!(page.next.as_ref(), page.digests.last());
    let end = Instant::now() + Duration::from_secs(30);
    while !stored.iter().all(|k| replica.join(k).exists()) {
        assert!(Instant::now() < end, "the replica got no key envelope");
        std::thread::sleep(Duration::from_millis(100));
    }

    // Refused: another signer, another vault, other bytes.
    let refused = |s: &RemoteStore, r: &[u8], why: &str| {
        let e = s.put_record(vault, r).unwrap_err();
        assert!(e.message.contains(why), "{why}: {}", e.message);
    };
    refused(&member, &sent[0], "grantDenied");
    refused(&dev, &record(vault, &SigningKey::generate()), "grantDenied");
    refused(
        &dev,
        &record(Id::random(), &owner.keys.device),
        "bindingMismatch",
    );
    let mut damaged = sent[0].clone();
    let last = damaged.len() - 1;
    damaged[last] ^= 1;
    refused(&dev, &damaged, "signatureInvalid");

    // A database that is older than storage takes them in again.
    w.service.stop();
    w.sql("DELETE FROM extra_records");
    w.service.restart("");
    assert_eq!(read(&member), sent);
}
