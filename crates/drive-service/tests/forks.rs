//! Storage that holds another valid revision at a number of the database is
//! a fork (HistoryContinuation.serviceRestore): the service names both and
//! does not start until the owner resolved it. What an interrupted or
//! repeated export leaves is no fork. Needs DRIVE_TEST_DATABASE_URL; see
//! `common`.

mod common;

use std::fs;
use std::path::PathBuf;

use common::*;
use drive_archive::crypto::SigningKey;
use drive_archive::model::{Continuation, Revision, RevisionBody};
use drive_archive::{layout, Digest, Id};
use drive_client::Session;
use drive_client::Store;

/// A signed revision that creates nothing.
fn revision(
    s: &Session,
    key: &SigningKey,
    on: (u64, Digest),
    reservation: (Id, Id),
    continuation: Option<Continuation>,
) -> Vec<u8> {
    let body = RevisionBody {
        operations: vec![],
        storage_roots: vec![],
    };
    Revision {
        vault_id: s.state.vault(),
        revision_id: Id::random(),
        number: on.0 + 1,
        predecessor: on.1,
        operation_ids: vec![reservation.1],
        reservation_id: reservation.0,
        signer_device: s.state.device(),
        scope_id: s.state.scope(),
        access_epoch: s.state.access_epoch,
        recovery_epoch: s.state.recovery_epoch,
        manifest_digests: vec![],
        authority: vec![],
        catalog_keys: vec![],
        continuation,
        created_at: clock(),
        body: drive_archive::crypto::seal(&body.encode(), &[&s.keys.catalog.recipient()]),
    }
    .seal(key)
}

#[test]
fn a_second_valid_revision_at_a_known_number_stops_the_start() {
    let Some(mut w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    s.mkdir("/One").unwrap();
    let base = s.head();
    s.mkdir("/Two").unwrap();
    let ours = s.head();
    s.mkdir("/Three").unwrap();
    let target = w.target.clone();
    let put = |bytes: &[u8]| -> PathBuf {
        let path = target.join(layout::new_record_key(&vault));
        fs::write(&path, bytes).unwrap();
        path
    };
    let ids = || (Id::random(), Id::random());

    // The same bytes under a second key, a revision that hangs on nothing
    // and one of an unknown signer stop nothing.
    let key: String = w.ask(&format!(
        "SELECT record_key FROM revisions WHERE digest = '\\x{}'",
        ours.1.hex()
    ));
    put(&fs::read(w.target.join(key)).unwrap());
    let loose = (base.0, Digest::of(b"no revision"));
    put(&revision(&s, &s.keys.device, loose, ids(), None));
    put(&revision(&s, &SigningKey::generate(), base, ids(), None));
    w.service.restart("");
    assert_eq!(
        device_store(&w, &s)
            .head(vault)
            .unwrap()
            .visible
            .map(|h| h.number),
        Some(4)
    );

    // Another valid one does.
    w.service.stop();
    let other = revision(&s, &s.keys.device, base, ids(), None);
    let second = put(&other);
    let refused = |w: &World| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_drive-service"))
            .arg("--config")
            .arg(&w.service.config)
            .output()
            .unwrap();
        assert!(!out.status.success(), "the service went on");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let said = refused(&w);
    for part in [
        vault.hex(),
        ours.1.hex(),
        Digest::of(&other).hex(),
        format!("revision {}", ours.0),
        "the owner must resolve this fork".into(),
    ] {
        assert!(said.contains(&part), "{part}: {said}");
    }

    // The owner keeps the branch of the service with a continuation that
    // names the head of the other one. Its records stay in storage.
    fs::remove_file(&second).unwrap();
    w.service.restart("");
    let dev = device_store(&w, &s);
    let head = s.head();
    let r = dev.reserve(vault, head.0, head.1, &[]).unwrap();
    let gives_up = Continuation {
        abandoned_number: ours.0,
        abandoned_digest: Digest::of(&other),
    };
    let sealed = revision(
        &s,
        &s.keys.device,
        head,
        (r.reservation_id, r.operation_id),
        Some(gives_up),
    );
    dev.publish(vault, &r, &sealed).unwrap();
    w.service.stop();
    put(&other);
    w.service.restart("");
    assert_eq!(
        dev.head(vault).unwrap().visible.map(|h| h.number),
        Some(head.0 + 1)
    );

    // What was added to the branch that was given up opens the fork again.
    w.service.stop();
    let given = (ours.0, Digest::of(&other));
    let more = revision(&s, &s.keys.device, given, ids(), None);
    put(&more);
    assert!(refused(&w).contains(&Digest::of(&other).hex()));
}
