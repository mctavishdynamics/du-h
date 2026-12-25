//! Device pairing through the service; see `common`. A pairing is never
//! approved unless the owner types the fingerprint that the new device
//! shows, and a new device refuses a grant that does not chain to its
//! trust anchor or names other keys.

mod common;

use std::sync::Arc;

use common::*;
use drive_archive::crypto::Identity;
use drive_archive::kit::{Kit, KitFile};
use drive_archive::model::{
    caps, Bootstrap, Envelope, KeyEnvelopeRecord, OpKind, Operation, RecipientKind,
};
use drive_archive::{Digest, Id};
use drive_client::pairing::{complete_pairing, fingerprint, PairingKeys, CODE_VERSION, PAIRABLE};
use drive_client::{Session, Store};
use drive_protocol as wire;
use drive_remote::{pairing_request, Failure, RemoteStore, VaultStore};

fn as_device(w: &World, keys: &PairingKeys) -> RemoteStore {
    w.store("owner")
        .with_device(keys.device_id, &keys.signing.seed())
}

fn ask(
    w: &World,
    keys: &PairingKeys,
    capabilities: u64,
) -> (wire::PairingCreated, [u8; 32], String) {
    let created = as_device(w, keys)
        .create_pairing(&wire::CreatePairing {
            vault_id: None,
            device_id: keys.device_id.hex(),
            signing_key: hex::encode(keys.signing.public()),
            unwrap_recipient: keys.unwrap_recipient(),
            platform: "linux".into(),
            capabilities,
            code_version: CODE_VERSION,
        })
        .expect("a pairing request");
    let (bootstrap, _) = Bootstrap::open(&created.bootstrap).unwrap();
    let anchor = bootstrap.trust_anchor;
    let shown = fingerprint(
        &anchor,
        Id::parse_hex(&created.request_id).unwrap(),
        keys.device_id,
        &keys.signing.public(),
        &keys.unwrap_recipient(),
    );
    (created, anchor, shown)
}

fn decide(
    owner: &RemoteStore,
    request: &str,
    approval: &drive_client::pairing::Approval,
) -> drive_remote::Result<String> {
    owner.decide_pairing(
        Id::parse_hex(request).unwrap(),
        &wire::DecidePairing {
            decision: "approve".into(),
            grant_id: Some(approval.grant_id.hex()),
            access_epoch: Some(approval.access_epoch),
            envelope: Some(wire::b64::encode(&approval.envelope)),
        },
    )
}

fn pending(owner: &RemoteStore, vault: Id, request: &str) -> drive_client::pairing::PairingRequest {
    let list = owner.list_pairings(vault).unwrap();
    let info = list
        .iter()
        .find(|p| p.request_id == request)
        .expect("a pending request");
    assert!(info.envelope.is_none());
    pairing_request(info).unwrap()
}

#[test]
fn a_device_pairs_only_with_the_typed_code_and_loses_access_on_revocation() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, kit, vault) = new_vault(&w);
    add_file(&mut owner, "shared.txt", b"from the owner");
    let owner_remote = device_store(&w, &owner);

    let keys = PairingKeys::generate();
    let (created, anchor, shown) = ask(&w, &keys, caps::READ | caps::CONTRIBUTE);
    assert_eq!(created.vault_id, vault.hex());
    let req = pending(&owner_remote, vault, &created.request_id);

    // A wrong code approves nothing and commits nothing.
    let before = owner.head();
    let wrong = owner
        .approve_pairing(
            &req,
            "AAAAA BBBBB CCCCC DDDDD",
            "laptop",
            caps::READ | caps::CONTRIBUTE,
        )
        .unwrap_err();
    assert!(
        wrong.message.contains("codes did not match"),
        "{}",
        wrong.message
    );
    assert_eq!(owner.head(), before);

    let approval = owner
        .approve_pairing(
            &req,
            &shown.to_lowercase(),
            "laptop",
            caps::READ | caps::CONTRIBUTE,
        )
        .unwrap();
    assert_eq!(
        decide(&owner_remote, &created.request_id, &approval).unwrap(),
        "approved"
    );
    let again = decide(&owner_remote, &created.request_id, &approval).unwrap_err();
    assert!(
        again.message.contains("alreadyDecided"),
        "{}",
        again.message
    );

    // The new device checks the grant and opens the vault.
    let info = as_device(&w, &keys)
        .get_pairing(Id::parse_hex(&created.request_id).unwrap())
        .unwrap();
    assert_eq!(info.state, "approved");
    let envelope = wire::b64::decode(info.envelope.as_deref().unwrap()).unwrap();
    let grant = Id::parse_hex(info.grant_id.as_deref().unwrap()).unwrap();
    let store = || {
        Arc::new(VaultStore {
            remote: as_device(&w, &keys),
            vault,
        })
    };
    let state = complete_pairing(
        store(),
        &keys,
        anchor,
        vault,
        grant,
        &envelope,
        "laptop",
        clock,
    )
    .unwrap();
    assert!(state.owner_seed.is_empty());
    let mut laptop = Session::open(store(), state, clock).unwrap();
    laptop.segment_bytes = 1024 * 1024;
    assert!(laptop.catalog.lookup("/shared.txt").is_some());
    add_file(
        &mut laptop,
        "from-laptop.txt",
        b"written by the paired device",
    );
    assert_eq!(
        restore_from_root(&w, &kit, "from-laptop.txt"),
        b"written by the paired device"
    );
    owner.reload().unwrap();
    assert!(owner.catalog.lookup("/from-laptop.txt").is_some());

    // A paired device cannot sign grants.
    assert!(laptop.revoke_device(owner.state.device()).is_err());
    let devices = owner_remote.devices(vault).unwrap();
    assert_eq!(devices.iter().filter(|d| d.state == "current").count(), 2);
    assert_eq!(as_device(&w, &keys).envelopes(vault).unwrap().len(), 1);

    // After the revocation the service refuses the device.
    owner.revoke_device(keys.device_id).unwrap();
    let refused = as_device(&w, &keys).send::<wire::Head>(
        "GET",
        &RemoteStore::path(&format!("/vaults/{vault}/head")),
        &[],
    );
    match refused {
        Err(Failure::Problem(p)) => assert_eq!(p.code, "grantDenied"),
        other => panic!("expected grantDenied, got {other:?}"),
    }
    assert!(laptop.reload().is_err());
    assert!(as_device(&w, &keys).envelopes(vault).is_err());
}

#[test]
fn forged_substituted_and_stale_pairings_are_refused() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    let owner_remote = device_store(&w, &owner);
    let real = PairingKeys::generate();
    let forged = PairingKeys::generate();
    let (real_req, anchor, real_code) = ask(&w, &real, caps::READ);
    let (forged_req, _, _) = ask(&w, &forged, caps::READ);

    // The service presents the forged request; the owner types the code of
    // the real device; the codes do not match.
    let presented = pending(&owner_remote, vault, &forged_req.request_id);
    let e = owner
        .approve_pairing(&presented, &real_code, "fake", caps::READ)
        .unwrap_err();
    assert!(e.message.contains("codes did not match"));

    // A code from a substituted trust anchor does not match either.
    let real_presented = pending(&owner_remote, vault, &real_req.request_id);
    let substituted = fingerprint(
        &[9u8; 32],
        real_presented.request_id,
        real.device_id,
        &real.signing.public(),
        &real.unwrap_recipient(),
    );
    assert!(owner
        .approve_pairing(&real_presented, &substituted, "x", caps::READ)
        .is_err());

    // A device whose app shows the older, cheaper code is told to update,
    // whatever is typed, and before that the list says so.
    w.sql("UPDATE pairings SET code_version = 1");
    let old = pending(&owner_remote, vault, &real_req.request_id);
    for code in [&real_code[..], "AAAAA AAAAA AAAAA AAAAA"] {
        let e = owner.approve_pairing(&old, code, "x", caps::READ);
        let e = e.unwrap_err().message;
        assert!(e.contains("older version") && e.contains("update"), "{e}");
    }
    let list = owner_remote.list_pairings(vault).unwrap();
    assert_eq!(
        drive_remote::pairing_shown(&list[0], clock())["outdated"],
        true
    );
    w.sql("UPDATE pairings SET code_version = 2");

    // Manage stays with owner devices.
    assert!(owner
        .approve_pairing(&real_presented, &real_code, "x", caps::READ | caps::MANAGE)
        .is_err());

    // An owner approves the other device with its own code. The service
    // refuses to relay that grant for the real request, and the real
    // device refuses a grant with other keys.
    let (forged_req2, _, forged_code2) = ask(&w, &forged, caps::READ);
    let other = pending(&owner_remote, vault, &forged_req2.request_id);
    let approval = owner
        .approve_pairing(&other, &forged_code2, "other", caps::READ)
        .unwrap();
    let mismatch = decide(&owner_remote, &real_req.request_id, &approval).unwrap_err();
    assert!(
        mismatch.message.contains("bindingMismatch"),
        "{}",
        mismatch.message
    );
    let store = Arc::new(VaultStore {
        remote: as_device(&w, &forged),
        vault,
    });
    let not_mine = complete_pairing(
        store,
        &real,
        anchor,
        vault,
        approval.grant_id,
        &approval.envelope,
        "x",
        clock,
    )
    .err()
    .expect("refused");
    assert!(
        not_mine
            .message
            .contains("not approved by a device with full access"),
        "{}",
        not_mine.message
    );

    // A grant checked against another trust anchor does not verify.
    let wrong_anchor = complete_pairing(
        Arc::new(VaultStore {
            remote: as_device(&w, &forged),
            vault,
        }),
        &forged,
        [9u8; 32],
        vault,
        approval.grant_id,
        &approval.envelope,
        "x",
        clock,
    )
    .err()
    .expect("refused");
    assert!(wrong_anchor
        .message
        .contains("not approved by a device with full access"));

    // A request expires after its lifetime.
    w.sql("UPDATE pairings SET expires_at = now() - interval '1 second' WHERE state = 'pending'");
    let expired = decide(&owner_remote, &real_req.request_id, &approval).unwrap_err();
    assert!(expired.message.contains("expired"), "{}", expired.message);

    // An owner device grants nothing for it, and takes a grant back when the
    // request ended before the service took the approval.
    let live = |s: &drive_client::Session| {
        let grants = &s.history.head().unwrap().state.grants;
        grants.values().filter(|g| g.revoked_at.is_none()).count()
    };
    let before = live(&owner);
    let id = Id::parse_hex(&real_req.request_id).unwrap();
    let e = drive_remote::approve_pairing(&mut owner, &owner_remote, id, &real_code, "x", None);
    assert!(e.unwrap_err().message.contains("expired"));
    assert_eq!(live(&owner), before);

    let late = PairingKeys::generate();
    let (late_req, _, late_code) = ask(&w, &late, caps::READ);
    let asked = pending(&owner_remote, vault, &late_req.request_id);
    let approval = owner
        .approve_pairing(&asked, &late_code, "late", caps::READ)
        .unwrap();
    assert_eq!(live(&owner), before + 1);
    w.sql("UPDATE pairings SET expires_at = now() - interval '1 second' WHERE state = 'pending'");
    let e = drive_remote::deliver_approval(&mut owner, &owner_remote, &asked, &approval);
    assert!(e.unwrap_err().message.contains("expired"));
    assert_eq!(live(&owner), before);
}

/// Pairs a device through the service and returns its keys and session.
fn join(
    w: &World,
    owner: &mut Session,
    vault: Id,
    capabilities: u64,
    given: Option<u64>,
) -> (PairingKeys, Session) {
    let keys = PairingKeys::generate();
    let (req, anchor, code) = ask(w, &keys, capabilities);
    let id = Id::parse_hex(&req.request_id).unwrap();
    let remote = device_store(w, owner);
    drive_remote::approve_pairing(owner, &remote, id, &code, "joined", given).unwrap();
    let store = || {
        Arc::new(VaultStore {
            remote: as_device(w, &keys),
            vault,
        })
    };
    let info = as_device(w, &keys).get_pairing(id).unwrap();
    let envelope = wire::b64::decode(info.envelope.as_deref().unwrap()).unwrap();
    let grant = Id::parse_hex(info.grant_id.as_deref().unwrap()).unwrap();
    let state = complete_pairing(
        store(),
        &keys,
        anchor,
        vault,
        grant,
        &envelope,
        "joined",
        clock,
    )
    .unwrap();
    let mut s = Session::open(store(), state, clock).unwrap();
    s.segment_bytes = 1024 * 1024;
    (keys, s)
}

#[test]
fn a_removal_changes_the_keys_and_the_other_devices_go_on() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, kit, vault) = new_vault(&w);
    let all = caps::READ | caps::CONTRIBUTE;
    let (lost, lost_session) = join(&w, &mut owner, vault, all, None);
    let (_, mut kept) = join(&w, &mut owner, vault, all, None);
    add_file(&mut kept, "one.txt", b"first epoch");
    owner.reload().unwrap();
    owner.revoke_device(lost.device_id).unwrap();
    add_file(&mut owner, "NEW-SECRET.txt", b"second epoch");

    // The removed device with a copy of the storage, and with no service in
    // between, opens nothing of it.
    let raw = drive_archive::source::LocalDir::open(&w.target).unwrap();
    let archive = drive_archive::archive::Archive::load(
        vec![Box::new(raw)],
        vault,
        &lost_session.trust_anchor().unwrap(),
    )
    .map_err(|f| f.error)
    .unwrap();
    let history = archive.history(&Default::default());
    assert_eq!(history.head_number(), owner.head().0);
    let (seen, stop) = archive.catalog(&history, &lost_session.device_keyring(), None);
    assert_eq!(stop.unwrap().revision, owner.head().0 - 1);
    assert!(seen.lookup("/one.txt").is_some() && seen.lookup("/NEW-SECRET.txt").is_none());
    for m in archive.manifests.values() {
        let old = m.manifest.access_epoch == 1;
        let key = archive.version_key(m, &lost_session.device_keyring());
        assert_eq!(key.is_ok(), old);
    }

    // The device that stays fetches its envelope and goes on, and the first
    // kit restores the files of both epochs.
    kept.reload().unwrap();
    assert_eq!(kept.state.access_epoch, 2);
    add_file(&mut kept, "two.txt", b"from the other device");
    assert_eq!(restore_from_root(&w, &kit, "one.txt"), b"first epoch");
    assert_eq!(
        restore_from_root(&w, &kit, "NEW-SECRET.txt"),
        b"second epoch"
    );
    assert_eq!(
        restore_from_root(&w, &kit, "two.txt"),
        b"from the other device"
    );
    let (_, third) = join(&w, &mut owner_again(&w, &owner), vault, all, None);
    assert!(third.catalog.lookup("/one.txt").is_some());
    assert!(third.catalog.lookup("/NEW-SECRET.txt").is_some());

    // Only an owner device stores envelopes, and only for current grants.
    let mine = owner.history.head().unwrap().state.grants.values();
    let grants: Vec<_> = mine.map(|g| (g.grant.grant_id, g.revoked_at)).collect();
    let envelope = |grant: Id| wire::DeviceEnvelope {
        grant_id: grant.hex(),
        access_epoch: 3,
        envelope: b"age-encryption.org/v1\nx".to_vec(),
    };
    let current = grants.iter().find(|g| g.1.is_none()).unwrap().0;
    let revoked = grants.iter().find(|g| g.1.is_some()).unwrap().0;
    let e = device_store(&w, &kept).store_envelopes(vault, vec![envelope(current)]);
    assert!(e.unwrap_err().message.contains("grantDenied"));
    let e = device_store(&w, &owner).store_envelopes(vault, vec![envelope(revoked)]);
    assert!(e.unwrap_err().message.contains("bindingMismatch"));
}

/// The same device after a restart, from its saved state.
fn owner_again(w: &World, s: &Session) -> Session {
    let store = VaultStore {
        remote: device_store(w, s),
        vault: s.state.vault(),
    };
    Session::open(Arc::new(store), s.state.clone(), clock).unwrap()
}

#[test]
fn a_second_owner_device_replaces_a_lost_first_one() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut a, kit, vault) = new_vault(&w);
    add_file(&mut a, "a.txt", b"kept");
    // A request that did not ask for manage cannot get it.
    let plain = PairingKeys::generate();
    let (req, _, code) = ask(&w, &plain, PAIRABLE);
    let remote = device_store(&w, &a);
    let id = Id::parse_hex(&req.request_id).unwrap();
    let e = drive_remote::approve_pairing(&mut a, &remote, id, &code, "x", Some(caps::ALL));
    assert!(e.unwrap_err().message.contains("did not ask"));
    // One that asked gets it only by the choice of the owner.
    let (_, without) = join(&w, &mut a, vault, caps::ALL, None);
    assert!(without.keys.owner.is_none());
    let (_, mut b) = join(&w, &mut a, vault, caps::ALL, Some(caps::ALL));
    assert!(b.keys.owner.is_some());

    b.revoke_device(a.state.device()).unwrap();
    assert!(a.reload().is_err());
    let (_, mut c) = join(&w, &mut b, vault, caps::ALL, Some(caps::ALL));
    let file = c.catalog.lookup("/a.txt").unwrap();
    for kind in [OpKind::Trash, OpKind::Purge] {
        c.commit(vec![Operation::new(kind, file)], &[]).unwrap();
    }
    add_file(&mut c, "c.txt", b"from the third");
    assert_eq!(restore_from_root(&w, &kit, "c.txt"), b"from the third");

    // An enrolled device asks to become an owner device.
    let mut d = owner_again(&w, &without);
    let remote = device_store(&w, &d);
    let (request, code, _) = drive_remote::ask_owner(&d, &remote, "linux").unwrap();
    assert_eq!(
        drive_remote::owner_status(&mut d, &remote, request).unwrap(),
        "pending"
    );
    let owner = device_store(&w, &c);
    let bad = "AAAAA BBBBB CCCCC DDDDD";
    assert!(
        drive_remote::approve_pairing(&mut c, &owner, request, bad, "d", Some(caps::ALL)).is_err()
    );
    drive_remote::approve_pairing(&mut c, &owner, request, &code, "d", Some(caps::ALL)).unwrap();
    assert_eq!(
        drive_remote::owner_status(&mut d, &remote, request).unwrap(),
        "owner"
    );
    d.revoke_device(b.state.device()).unwrap();
}

#[test]
fn a_new_recovery_key_replaces_a_lost_kit_through_the_service() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut a, old, vault) = new_vault(&w);
    let contributor = caps::READ | caps::CONTRIBUTE;
    let (_, b) = join(&w, &mut a, vault, contributor, None);
    let (gone, _) = join(&w, &mut a, vault, contributor, None);
    add_file(&mut a, "one.txt", b"first");
    a.revoke_device(gone.device_id).unwrap();
    add_file(&mut a, "two.txt", b"second");

    let text = a.begin_recovery_change(vec![]).unwrap().render(None, None);
    let new = || match Kit::parse(&text).unwrap() {
        KitFile::Open(k) => k,
        KitFile::Protected(_) => panic!("protected"),
    };
    a.test_recovery_kit(&new()).unwrap();
    assert!(a.continue_recovery_change(1).unwrap().outstanding > 0);
    // The page is opened again and goes on.
    let mut a = owner_again(&w, &a);
    while a.continue_recovery_change(2).unwrap().outstanding > 0 {}
    a.finish_recovery_change(None).unwrap();
    add_file(&mut a, "three.txt", b"third");
    let files = [
        ("one.txt", b"first".as_slice()),
        ("two.txt", b"second"),
        ("three.txt", b"third"),
    ];
    for (name, data) in files {
        assert_eq!(restore_from_root(&w, &new(), name), data);
    }

    // The second reader restores the same with the new kit, and with the
    // old one it does not write what came after it.
    let go = w.dir.path().join("drive-recover-go");
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../readers/go");
    let built = std::process::Command::new("go")
        .args(["build", "-o"])
        .arg(&go)
        .arg("./cmd/drive-recover-go")
        .current_dir(source)
        .status();
    match built {
        Ok(s) => assert!(s.success()),
        Err(_) => return skip("the Go reader, since Go is missing"),
    }
    let restore = |kit: &Kit, name: &str| {
        let (key, out) = (
            w.dir.path().join(format!("{name}.kit")),
            w.dir.path().join(name),
        );
        std::fs::write(&key, kit.render(None, None)).unwrap();
        let r = std::process::Command::new(&go)
            .args(["restore", "--key-file"])
            .arg(&key)
            .arg("--source")
            .arg(&w.target)
            .arg("--output")
            .arg(&out)
            .output()
            .unwrap();
        (r.status.success(), out)
    };
    let (ok, out) = restore(&new(), "go-new");
    assert!(ok);
    for (name, data) in files {
        assert_eq!(std::fs::read(out.join(name)).unwrap(), data);
    }
    let (ok, out) = restore(&old, "go-old");
    assert!(!ok && !out.join("three.txt").exists());

    // The service takes envelopes only of an owner device, for a pinned key
    // and a record of the vault.
    let record = |s: &Session, owner: Digest, epoch: u64| {
        KeyEnvelopeRecord {
            vault_id: vault,
            owner_digest: owner,
            envelope: Envelope::wrap(
                &Identity::generate(),
                RecipientKind::Recovery,
                epoch,
                &new().recovery_identity.recipient(),
            ),
            signer_device: s.state.device(),
        }
        .seal(&s.keys.device)
    };
    let put = |s: &Session, r: &[u8]| device_store(&w, s).put_record(vault, r);
    let head = a.head().1;
    put(&a, &record(&a, head, 2)).unwrap();
    for (s, owner, epoch, why) in [
        (&a, head, 9, "bindingMismatch"),
        (&a, Digest::of(b"other"), 2, "bindingMismatch"),
        (&b, head, 2, "grantDenied"),
    ] {
        let e = put(s, &record(s, owner, epoch)).unwrap_err();
        assert!(e.message.contains(why), "{e}");
    }

    // A database that is older than storage takes them in again, also after
    // the owner device that signed them was replaced.
    let (_, mut second) = join(&w, &mut a, vault, caps::ALL, Some(caps::ALL));
    second.revoke_device(a.state.device()).unwrap();
    let kept = "SELECT count(*) FROM extra_records WHERE kind = 'envelope'";
    let before = query(&w, kept);
    assert_ne!(before, "0");
    w.service.stop();
    w.sql("DELETE FROM extra_records");
    w.service.restart("");
    assert_eq!(query(&w, kept), before);
}

/// The answer to a revocation gets lost while the database stores it. The
/// device is refused all the same, and the owner device finds out by itself
/// that the revocation arrived.
#[test]
fn a_revocation_whose_client_left_still_counts() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    let keys = PairingKeys::generate();
    let (created, _, shown) = ask(&w, &keys, caps::READ);
    let remote = device_store(&w, &owner);
    let req = pending(&remote, vault, &created.request_id);
    let approval = owner
        .approve_pairing(&req, &shown, "laptop", caps::READ)
        .unwrap();
    decide(&remote, &created.request_id, &approval).unwrap();
    as_device(&w, &keys).head(vault).unwrap();

    slow_commits(&w);
    let mut leaving = session_at(&w, &owner, &leaving_client(&w, "/commits "));
    assert_eq!(leaving.revoke_device(keys.device_id).unwrap(), 1);
    // The database is still at work; this request waits for it.
    for _ in 0..2 {
        let refused = as_device(&w, &keys).send::<wire::Head>(
            "GET",
            &RemoteStore::path(&format!("/vaults/{vault}/head")),
            &[],
        );
        assert_eq!(problem_code(refused), "grantDenied");
    }
}

/// Sends a revision that this device signs without the checks of a client.
fn commit_raw(
    s: &Session,
    ops: Vec<Operation>,
    change: impl FnOnce(&mut drive_archive::model::Revision),
) -> drive_remote::Result<(u64, Digest)> {
    let (number, digest) = s.head();
    let vault = s.state.vault();
    let r = s.store.reserve(vault, number, digest, &[])?;
    let (key, device) = (&s.keys.device, s.state.device());
    let made = s.sign_revision(number, digest, ops, &[], None, key, device);
    let mut rev = drive_archive::model::Revision::open(&made)
        .unwrap()
        .revision;
    rev.reservation_id = r.reservation_id;
    rev.operation_ids = vec![r.operation_id];
    change(&mut rev);
    let bytes = rev.seal(key);
    s.store.publish(vault, &r, &bytes)?;
    Ok((number + 1, Digest::of(&bytes)))
}

#[test]
fn only_an_owner_device_starts_an_epoch_or_goes_on_from_an_earlier_revision() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    let given = caps::READ | caps::CONTRIBUTE;
    let (_, mut b) = join(&w, &mut owner, vault, given, None);
    let e = commit_raw(&b, vec![], |r| r.access_epoch += 1).unwrap_err();
    assert!(e.message.contains("grantDenied"), "{e}");
    // Nor does any device write another time than the present one.
    let long = 31 * 86400;
    for change in [
        |r: &mut drive_archive::model::Revision, d: u64| r.created_at -= d,
        |r: &mut drive_archive::model::Revision, d: u64| r.created_at += d,
    ] {
        w.sql("UPDATE reservations SET state = 'released'");
        let e = commit_raw(&b, vec![], |r| change(r, long)).unwrap_err();
        assert!(e.message.contains("check the clock"), "{e}");
    }
    let before = b.head();
    w.sql("UPDATE reservations SET state = 'released'");
    add_file(&mut b, "a.txt", b"a");
    let end = b.head();
    let e = b.store.reserve_instead(vault, before, end).unwrap_err();
    assert!(e.message.contains("grantDenied"), "{e}");
    owner.reload().unwrap();
    // The owner names another end, or a revision that is not there.
    let other = Digest::of(b"other");
    for (on, over) in [(before, (end.0, other)), ((before.0, other), end)] {
        let e = owner.store.reserve_instead(vault, on, over).unwrap_err();
        assert!(e.message.contains("staleHead"), "{e}");
    }
}

/// A device that may only contribute signs a revision that no reader can
/// apply. The owner device goes on from the one before it, and a database
/// from a backup, taken before or after that revision, ends the same way.
#[test]
fn an_owner_repairs_a_head_through_the_service() {
    for backup_after in [false, true] {
        let Some(mut w) = World::new() else {
            skip("DRIVE_TEST_DATABASE_URL is not set");
            return;
        };
        let (mut owner, kit, vault) = new_vault(&w);
        add_file(&mut owner, "a.txt", b"a");
        let given = caps::READ | caps::CONTRIBUTE;
        let (bad, b) = join(&w, &mut owner, vault, given, None);
        let (_, mut other) = join(&w, &mut owner, vault, given, None);
        owner.reload().unwrap();
        other.reload().unwrap();
        let mut b = owner_again(&w, &b);
        b.reload().unwrap();
        let backup = |w: &mut World| {
            w.service.stop();
            w.back_up_database();
            w.service.restart("");
        };
        if !backup_after {
            backup(&mut w);
        }
        let node = owner.catalog.lookup("/a.txt").unwrap();
        let keep = owner.head();
        let end = commit_raw(&b, vec![Operation::new(OpKind::Purge, node)], |_| ()).unwrap();
        if backup_after {
            backup(&mut w);
        }

        assert!(owner.reload().is_err());
        owner.refresh().unwrap();
        assert!(owner.warning().unwrap().contains(&bad.device_id.hex()));
        let store = || {
            Arc::new(VaultStore {
                remote: device_store(&w, &owner),
                vault,
            })
        };
        let v = drive_client::resolve::overview(&*store(), &owner.state, clock).unwrap();
        assert_eq!(v["kind"], "repair", "{v}");
        let typed = v["choices"][0]["confirm"].as_str().unwrap();
        let state = owner.state.clone();
        let mut s = drive_client::resolve::resolve_history(
            store(),
            state,
            clock,
            keep.1,
            None,
            typed,
            None,
        )
        .unwrap();
        assert_eq!(s.head().0, end.0, "the same number, another revision");
        s.segment_bytes = 1024 * 1024;
        add_file(&mut s, "after.txt", b"after");
        other.refresh().unwrap();
        assert!(other.catalog.lookup("/after.txt").is_some());
        assert!(b.store.source().is_err(), "the device was removed");

        for restored in [false, true] {
            if restored {
                w.service.stop();
                w.restore_database();
                w.service.restart("");
                other.reload().unwrap();
                assert_eq!(other.head(), s.head());
                add_file(&mut other, "later.txt", b"later");
                assert_eq!(restore_from_root(&w, &kit, "later.txt"), b"later");
            }
            assert_eq!(restore_from_root(&w, &kit, "after.txt"), b"after");
            let abandoned = query(&w, "SELECT count(*)::text FROM abandoned_revisions");
            assert_eq!(abandoned, "1");
        }
    }
}

/// The keys change between the manifest of an upload and its commit.
#[test]
fn an_upload_of_the_daemon_is_wrapped_again_after_a_removal() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let hold = w.dir.path().join("hold");
    let fault = format!("hold-after-manifest={}", hold.display());
    let desk = Desk::with(&w, &[("DRIVE_DAEMON_FAULT", &fault)]);
    let mut s = desk.session(&w);
    let vault = s.state.vault();
    let given = caps::READ | caps::CONTRIBUTE;
    let (gone, removed) = join(&w, &mut s, vault, given, None);

    let job = desk.ok(&["upload", &desk.file("a.txt", b"secret"), "/"])["job"].clone();
    until("the manifest is sent", || hold.exists());
    s.reload().unwrap();
    s.revoke_device(gone.device_id).unwrap();
    std::fs::remove_file(&hold).unwrap();
    desk.wait(job.as_i64().unwrap(), "complete");

    s.reload().unwrap();
    let node = &s.catalog.nodes[&s.catalog.lookup("/a.txt").unwrap()];
    let v = node.current_version().unwrap();
    assert_eq!(s.read_version(v).unwrap(), b"secret");
    let m = &s.archive.manifests[&v.manifest_digest].manifest;
    let opens = |k: &Identity| m.key_envelopes.iter().any(|e| e.unwrap(k).is_ok());
    assert!(opens(&s.keys.scope_access));
    assert!(!opens(&removed.keys.scope_access));
}

/// The service refuses a new file for earlier keys, whatever the client
/// thinks of it.
#[test]
fn the_service_refuses_a_file_for_earlier_keys() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    let given = caps::READ | caps::CONTRIBUTE;
    let (gone, _) = join(&w, &mut owner, vault, given, None);
    let staged = owner.stage_bytes(b"x", 1, "x.txt").unwrap();
    owner.revoke_device(gone.device_id).unwrap();
    let names = |r: &mut drive_archive::model::Revision| {
        r.manifest_digests = vec![staged.manifest_digest];
    };
    let e = commit_raw(&owner, vec![], names).unwrap_err();
    assert!(e.message.contains("staleKeys"), "{e}");
}

/// A device that is enrolled asks to become an owner device, and the
/// approval comes too late or its answer is lost.
#[test]
fn an_expired_owner_request_leaves_the_device_enrolled() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    let given = caps::READ | caps::CONTRIBUTE;
    let (keys, mut device) = join(&w, &mut owner, vault, given, None);
    let owner_remote = device_store(&w, &owner);
    let held = |s: &Session| {
        let grants = &s.history.head().unwrap().state.grants;
        let mut all: Vec<u64> = grants
            .values()
            .filter(|g| g.grant.device_id == keys.device_id && g.revoked_at.is_none())
            .map(|g| g.grant.capabilities)
            .collect();
        all.sort();
        all
    };
    let (req, _, code) = ask(&w, &keys, caps::ALL);
    let asked = pending(&owner_remote, vault, &req.request_id);
    let approval = owner
        .approve_pairing(&asked, &code, "laptop", caps::ALL)
        .unwrap();
    w.sql("UPDATE pairings SET expires_at = now() - interval '1 second' WHERE state = 'pending'");
    let e = drive_remote::deliver_approval(&mut owner, &owner_remote, &asked, &approval);
    assert!(e.unwrap_err().message.contains("expired"));
    assert_eq!(held(&owner), [given]);
    device.reload().unwrap();
    add_file(&mut device, "still.txt", b"here");
    owner.reload().unwrap();
    assert!(owner.catalog.lookup("/still.txt").is_some());

    // Without any answer nothing is taken back.
    let (req, _, code) = ask(&w, &keys, caps::ALL);
    let asked = pending(&owner_remote, vault, &req.request_id);
    let approval = owner
        .approve_pairing(&asked, &code, "laptop", caps::ALL)
        .unwrap();
    let away = RemoteStore::new("http://127.0.0.1:9", "")
        .with_device(owner.state.device(), &owner.keys.device.seed());
    let e = drive_remote::deliver_approval(&mut owner, &away, &asked, &approval).unwrap_err();
    assert!(e.message.contains("did not say"), "{e}");
    assert_eq!(held(&owner), [given, caps::ALL]);
}

/// A restored database lacks the keys that a removal sent out. The owner
/// device sends them again when it opens the vault.
#[test]
fn an_owner_device_sends_lost_keys_again() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let desk = Desk::new(&w);
    let mut s = desk.session(&w);
    let vault = s.state.vault();
    let given = caps::READ | caps::CONTRIBUTE;
    let (gone, _) = join(&w, &mut s, vault, given, None);
    let (_, waits) = join(&w, &mut s, vault, given, None);
    s.reload().unwrap();
    s.revoke_device(gone.device_id).unwrap();
    // The daemon has the new keys before they get lost.
    desk.ok(&["mkdir", "/after"]);
    for by_hand in [false, true] {
        w.sql("DELETE FROM device_envelopes");
        let store = VaultStore {
            remote: device_store(&w, &waits),
            vault,
        };
        let e = Session::open(Arc::new(store), waits.state.clone(), clock);
        let e = e.err().expect("no keys");
        assert!(e.message.contains("sends them again"), "{e}");
        if by_hand {
            assert_eq!(desk.ok(&["send-keys"])["sent"], 2);
        } else {
            desk.ok(&["lock"]);
            desk.unlock();
            until("the keys are sent", || {
                query(&w, "SELECT count(*) FROM device_envelopes") != "0"
            });
        }
        let again = owner_again(&w, &waits);
        assert!(again.catalog.lookup("/after").is_some());
        let left = device_store(&w, &s).devices(vault).unwrap();
        assert!(left.iter().all(|d| !d.lacks_keys));
    }
}

/// The history that a removed device still reads proves its removal by its
/// signatures (Revocation). It gets nothing else.
#[test]
fn a_removed_device_reads_the_history_up_to_its_removal_and_nothing_else() {
    use drive_archive::history::{verify, BranchSelector};
    use drive_archive::layout;
    use drive_archive::model::Revision;

    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    add_file(&mut owner, "a.txt", b"before");
    let all = caps::READ | caps::CONTRIBUTE;
    let (keys, _) = join(&w, &mut owner, vault, all, None);
    let member = as_device(&w, &keys);
    let node = owner.resolve("/a.txt").unwrap();
    let v = owner.catalog.nodes[&node].versions[0].clone();
    assert!(member.source_of(vault).is_ok());

    owner.revoke_device(keys.device_id).unwrap();
    let at = owner.head().0;
    add_file(&mut owner, "after.txt", b"after");

    let source = member.history_of(vault).unwrap();
    let bootstrap = source
        .get(&layout::bootstrap_key(&vault), 1 << 20)
        .unwrap()
        .unwrap();
    let (bootstrap, digest) = Bootstrap::open(&bootstrap).unwrap();
    let mut revisions = drive_archive::history::Revisions::new();
    for key in source.list(&layout::records_prefix(&vault)).unwrap() {
        let r = Revision::open(&source.get(&key, 1 << 24).unwrap().unwrap()).unwrap();
        revisions.insert(r.digest, r.into());
    }
    assert_eq!(revisions.len() as u64, at);
    let h = verify(&bootstrap, digest, &revisions, &BranchSelector::None);
    assert_eq!(h.head_number(), at);
    let mut grants = h.head().unwrap().state.grants.values();
    let mine = grants.find(|g| g.grant.device_id == keys.device_id);
    assert_eq!(mine.unwrap().revoked_at, Some(at));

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
    let denied = |method: &str, path: &str, body: &[u8]| {
        let r = member.send::<serde_json::Value>(method, path, body);
        assert_eq!(problem_code(r), "grantDenied", "{path}");
    };
    let records = wire::RecordsRequest {
        bootstrap: true,
        manifests: vec![v.manifest_digest.hex()],
    };
    let records = serde_json::to_vec(&records).unwrap();
    denied("POST", &path("/records"), &records);
    for rest in ["/head", "/coverage", "/key-envelopes", "/usage"] {
        denied("GET", &path(rest), &[]);
    }
    let object = RemoteStore::object_path(vault, v.version_id, Id::random());
    denied("GET", &object, &[]);
    let head = owner.head();
    let e = member.reserve(vault, head.0, head.1, &[]).err().unwrap();
    assert!(e.message.contains("grantDenied"), "{e}");
    // A whole read says that it is refused, instead of an old vault.
    let e = member.source_of(vault).err().unwrap();
    assert!(e.message.contains("grantDenied"), "{e}");

    // Another key for the same device and another account learn nothing.
    let revisions = path("/revisions");
    let read = |s: &RemoteStore| {
        let r = s.send::<wire::RevisionsPage>("GET", &revisions, &[]);
        problem_code(r)
    };
    let forged = w.store("owner").with_device(keys.device_id, &[7; 32]);
    assert_ne!(read(&forged), "notFound");
    let stranger = w
        .store("intruder")
        .with_device(keys.device_id, &keys.signing.seed());
    assert_eq!(read(&stranger), "notFound");
}

/// A removal fences the uploads of the device in its own transaction. What a
/// write under way takes stays counted until that write ended.
#[test]
fn a_removal_fences_uploads_and_frees_their_capacity_once_they_settled() {
    use drive_archive::model::segment_object_bound;

    let Some(mut w) = World::configured("", "quota_bytes = 1000000\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut owner, _kit, vault) = new_vault(&w);
    let all = caps::READ | caps::CONTRIBUTE;
    let (keys, _) = join(&w, &mut owner, vault, all, None);
    w.service.restart("before-object-write");
    let (dev, member) = (device_store(&w, &owner), as_device(&w, &keys));
    let plain = sample(300_000, "in flight");
    let bound = segment_object_bound(plain.len() as u64);
    let open = member
        .start_upload(vault, Id::random(), &[bound, bound])
        .unwrap();
    let sid = Id::parse_hex(&open.session_id).unwrap();
    let sealed = drive_client::seal_segment(&Identity::generate(), &plain);
    let room = || dev.start_upload(vault, Id::random(), &[500_000]);
    assert!(room().unwrap_err().message.contains("quotaExceeded"));
    std::thread::scope(|t| {
        let write = t.spawn(|| {
            let object = sealed.reference.object_id;
            member.put_segment(sid, 0, Id::random(), object, &sealed.object)
        });
        until("the attempt", || {
            query(&w, "SELECT count(*) FROM segment_attempts") == "1"
        });
        owner.revoke_device(keys.device_id).unwrap();
        let state = "SELECT state FROM upload_sessions ORDER BY last_activity LIMIT 1";
        assert_eq!(query(&w, state), "fenced");
        if !write.is_finished() {
            let full = room();
            assert!(write.is_finished() || full.is_err(), "counted too early");
        }
        let refused = write.join().unwrap().unwrap_err();
        assert!(refused.message.contains("sessionFenced"), "{refused}");
    });
    until("the capacity is free again", || room().is_ok());
    let late = member.start_upload(vault, Id::random(), &[10]);
    assert!(late.unwrap_err().message.contains("grantDenied"));
}
