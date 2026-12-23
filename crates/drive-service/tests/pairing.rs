//! Device pairing through the service; see `common`. A pairing is never
//! approved unless the owner types the fingerprint that the new device
//! shows, and a new device refuses a grant that does not chain to its
//! trust anchor or names other keys.

mod common;

use std::sync::Arc;

use common::*;
use drive_archive::model::{caps, Bootstrap};
use drive_archive::Id;
use drive_client::pairing::{complete_pairing, fingerprint, PairingKeys};
use drive_client::Session;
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
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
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
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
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
        not_mine.message.contains("not approved by an owner device"),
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
        .contains("not approved by an owner device"));

    // A request expires after its lifetime.
    std::thread::sleep(std::time::Duration::from_secs(5));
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
    std::thread::sleep(std::time::Duration::from_secs(5));
    let e = drive_remote::deliver_approval(&mut owner, &owner_remote, &asked, &approval);
    assert!(e.unwrap_err().message.contains("expired"));
    assert_eq!(live(&owner), before);
}

/// The answer to a revocation gets lost while the database stores it. The
/// device is refused all the same.
#[test]
fn a_revocation_whose_client_left_still_counts() {
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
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
    leaving.revoke_device(keys.device_id).unwrap_err();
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
