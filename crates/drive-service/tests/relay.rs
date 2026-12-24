//! The relay and publication against a real PostgreSQL; see `common`.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use drive_archive::model::{OpKind, Operation, Revision};
use drive_archive::{Digest, Id};
use drive_client::{Session, Store};
use drive_protocol as wire;
use drive_remote::{RemoteStore, VaultStore};

#[test]
fn relay_round_trip_restores_from_the_recovery_root() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut session, kit, vault) = new_vault(&w);
    let data = sample(3 * 1024 * 1024 + 12345, "PLAINTEXT-MARKER-relay");
    add_file(&mut session, "secret-name.bin", &data);
    session.mkdir("/Holiday folder").expect("mkdir");
    add_file(&mut session, "empty.txt", b"");

    let head = device_store(&w, &session).head(vault).unwrap();
    assert_eq!(head.visible.as_ref().map(|h| h.number), Some(4));
    assert!(head.pending.is_empty());
    assert_eq!(session.head().0, 4);

    // The reader restores from the recovery root alone.
    assert_eq!(restore_from_root(&w, &kit, "secret-name.bin"), data);
    assert_eq!(restore_from_root(&w, &kit, "empty.txt"), b"");

    // No plaintext and no name reached storage.
    let stored = every_stored_byte(&w.target);
    assert!(!contains(&stored, b"PLAINTEXT-MARKER-relay"));
    assert!(!contains(&stored, b"secret-name"));
    assert!(!contains(&stored, b"Holiday folder"));

    // A second session of the device reads the same history.
    let seed: [u8; 32] = hex::decode(&session.state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    let again = Session::open(
        Arc::new(VaultStore {
            remote: w.store("owner").with_device(session.state.device(), &seed),
            vault,
        }),
        session.state.clone(),
        clock,
    )
    .unwrap();
    assert_eq!(again.head(), session.head());
    assert!(again.catalog.lookup("/secret-name.bin").is_some());
}

#[test]
fn the_service_refuses_what_the_protocol_forbids() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut session, _kit, vault) = new_vault(&w);
    add_file(&mut session, "a.txt", b"first file");
    let dev = device_store(&w, &session);
    let (number, digest) = session.head();

    // Another account sees nothing; a device without a grant is denied.
    let other = w
        .store("intruder")
        .with_device(session.state.device(), &[1; 32]);
    assert_eq!(
        problem_code(other.send::<wire::Head>(
            "GET",
            &RemoteStore::path(&format!("/vaults/{vault}/head")),
            &[]
        )),
        "notFound"
    );
    let stranger = w.store("owner").with_device(Id::random(), &[2; 32]);
    assert_eq!(
        problem_code(stranger.send::<wire::Head>(
            "GET",
            &RemoteStore::path(&format!("/vaults/{vault}/head")),
            &[]
        )),
        "grantDenied"
    );
    let no_session = RemoteStore::new(&w.service.url, "not-a-token");
    assert_eq!(
        problem_code(no_session.send::<wire::Head>(
            "GET",
            &RemoteStore::path(&format!("/vaults/{vault}/head")),
            &[]
        )),
        "unauthorized"
    );

    // A stale predecessor and a second reservation are refused.
    let reserve = |n: u64, d: Digest| {
        serde_json::to_vec(&wire::Reserve {
            operation_id: Id::random().hex(),
            predecessor_number: n,
            predecessor_digest: d.hex(),
            expected_versions: vec![],
            versions: vec![],
        })
        .unwrap()
    };
    let rpath = RemoteStore::path(&format!("/vaults/{vault}/reservations"));
    assert_eq!(
        problem_code(dev.send::<wire::Reserved>("POST", &rpath, &reserve(number - 1, digest))),
        "staleHead"
    );
    let held: wire::Reserved = dev.send("POST", &rpath, &reserve(number, digest)).unwrap();
    assert_eq!(
        problem_code(dev.send::<wire::Reserved>("POST", &rpath, &reserve(number, digest))),
        "reservationBusy"
    );
    let _ = held;

    // A commit repeats with its own bytes and conflicts with other bytes.
    // The held reservation expires first.
    std::thread::sleep(Duration::from_secs(3));
    let reservation = dev.reserve(vault, number, digest, &[]).unwrap();
    let bytes = {
        let mut op = Operation::new(OpKind::CreateFolder, Id::random());
        op.parent_id = Some(session.state.root());
        op.name = Some(b"folder".to_vec());
        let body = drive_archive::model::RevisionBody {
            operations: vec![op],
            storage_roots: vec![],
        };
        Revision {
            vault_id: vault,
            revision_id: Id::random(),
            number: number + 1,
            predecessor: digest,
            operation_ids: vec![reservation.operation_id],
            reservation_id: reservation.reservation_id,
            signer_device: session.state.device(),
            scope_id: session.state.scope(),
            access_epoch: session.state.access_epoch,
            recovery_epoch: session.state.recovery_epoch,
            manifest_digests: vec![],
            authority: vec![],
            catalog_keys: vec![],
            continuation: None,
            created_at: clock(),
            body: drive_archive::crypto::seal(&body.encode(), &[&session.keys.catalog.recipient()]),
        }
    };
    let sealed = bytes.seal(&session.keys.device);
    dev.publish(vault, &reservation, &sealed).unwrap();
    dev.publish(vault, &reservation, &sealed)
        .expect("a repeat returns the result");
    let mut other_bytes = bytes.clone();
    other_bytes.created_at += 1;
    let commit = serde_json::to_vec(&wire::Commit {
        reservation_id: reservation.reservation_id.hex(),
        operation_id: reservation.operation_id.hex(),
        revision: other_bytes.seal(&session.keys.device),
    })
    .unwrap();
    assert_eq!(
        problem_code(dev.send::<wire::CommitStatus>(
            "POST",
            &RemoteStore::path(&format!("/vaults/{vault}/commits")),
            &commit
        )),
        "operationConflict"
    );
    session.reload().unwrap();
    assert!(session.catalog.lookup("/folder").is_some());

    // The relay forwards only ciphertext, keeps the winner of a segment and
    // refuses other bytes for a confirmed index.
    let start = serde_json::to_vec(&wire::StartUpload {
        operation_id: Id::random().hex(),
        bounds: vec![4096],
        route: "relay".into(),
    })
    .unwrap();
    let info: wire::UploadSessionInfo = dev
        .send(
            "POST",
            &RemoteStore::path(&format!("/vaults/{vault}/uploads")),
            &start,
        )
        .unwrap();
    let put = |attempt: Id, object: Id, body: &[u8]| {
        dev.send::<wire::Receipt>(
            "PUT",
            &RemoteStore::path(&format!(
                "/uploads/{}/segments/0?attempt={attempt}&object={object}&length={}&digest={}",
                info.session_id,
                body.len(),
                Digest::of(body).hex()
            )),
            body,
        )
    };
    assert_eq!(
        problem_code(put(Id::random(), Id::random(), b"plain text, no age")),
        "notCiphertext"
    );
    let recipient = session.keys.scope_access.recipient();
    let winner =
        drive_archive::model::segment_record(&drive_archive::crypto::seal(b"one", &[&recipient]));
    let late =
        drive_archive::model::segment_record(&drive_archive::crypto::seal(b"two", &[&recipient]));
    let (old_attempt, old_object) = (Id::random(), Id::random());
    let receipt = put(Id::random(), Id::random(), &winner).unwrap();
    assert_eq!(
        problem_code(put(old_attempt, old_object, &late)),
        "conflictingBytes"
    );
    let again = put(
        Id::parse_hex(&receipt.attempt_id).unwrap(),
        Id::parse_hex(&receipt.object_id).unwrap(),
        &winner,
    )
    .unwrap();
    assert_eq!(again, receipt);
    let receipts: wire::ReceiptsPage = dev
        .send(
            "GET",
            &RemoteStore::path(&format!("/uploads/{}/receipts", info.session_id)),
            &[],
        )
        .unwrap();
    assert_eq!(receipts.confirmed, vec![receipt]);
    assert!(receipts.missing.is_empty());
    let bounded = put(Id::random(), Id::random(), &vec![0u8; 5000]);
    assert_eq!(problem_code(bounded), "lengthMismatch");
}

/// Kills the service at each fault point of publication and of the relay;
/// after a restart the change converges, and the reader and the index agree.
#[test]
fn publication_survives_a_crash_at_every_point() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut session, kit, vault) = new_vault(&w);
    for point in [
        "after-accept",
        "before-export",
        "after-export",
        "before-visible",
    ] {
        let name = format!("{point}.bin");
        let data = sample(1500 * 1024, &format!("MARKER-{point}"));
        let staged = session.stage_bytes(&data, 0, &name).unwrap();
        w.service.restart(point);
        let id = Id::random();
        let mut op = Operation::new(OpKind::CreateFile, id);
        op.parent_id = Some(session.state.root());
        op.name = Some(name.as_bytes().to_vec());
        op.version_id = Some(staged.version_id);
        op.manifest_digest = Some(staged.manifest_digest);
        let before = session.head().0;
        let result = session.commit(vec![op], &[staged]);
        assert!(
            result.is_err(),
            "{point}: the commit should not report success"
        );
        assert_eq!(
            w.service.expect_exit(),
            86,
            "{point}: the service stopped at the point"
        );
        w.service.restart("");
        // The accepted change converges to visible without a resend.
        let dev = device_store(&w, &session);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let head = dev.head(vault).unwrap();
            if head.visible.as_ref().map(|h| h.number) == Some(before + 1)
                && head.pending.is_empty()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{point}: the revision did not become visible"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        session.reload().unwrap();
        assert_eq!(session.head().0, before + 1, "{point}");
        assert_eq!(restore_from_root(&w, &kit, &name), data, "{point}");
    }

    // The relay: a crash after the object write and after the receipt.
    for point in ["after-object-write", "after-receipt"] {
        w.service.restart(point);
        let name = format!("{point}.bin");
        let data = sample(800 * 1024, &format!("MARKER-{point}"));
        assert!(session.stage_bytes(&data, 0, &name).is_err(), "{point}");
        assert_eq!(w.service.expect_exit(), 86, "{point}");
        w.service.restart("");
        // A new upload of the file succeeds; the abandoned objects are
        // staging garbage and never part of a version.
        add_file(&mut session, &name, &data);
        assert_eq!(restore_from_root(&w, &kit, &name), data, "{point}");
    }
}

/// A stop on request is quick and clean, and a database of a newer service
/// is refused.
#[test]
fn the_service_stops_cleanly_and_refuses_a_newer_schema() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    w.service.wait_ready();
    let pid = w.service.child.id().to_string();
    let asked = Instant::now();
    assert!(std::process::Command::new("kill")
        .arg(&pid)
        .status()
        .unwrap()
        .success());
    assert_eq!(w.service.expect_exit(), 0);
    assert!(asked.elapsed() < Duration::from_secs(9));
    // A database from before the second number, as it runs today.
    w.sql("ALTER TABLE schema_version DROP COLUMN oldest_service");
    w.service.restart("");
    w.service.wait_ready();
    // A newer service was here, and this one can still work with its schema.
    w.service.stop();
    w.sql("INSERT INTO schema_version (version, oldest_service) VALUES (998, 1)");
    w.service.restart("");
    w.service.wait_ready();
    new_vault(&w);
    w.service.stop();
    // The next one changed what this one relies on.
    w.sql("INSERT INTO schema_version (version, oldest_service) VALUES (999, 999)");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_drive-service"))
        .arg("--config")
        .arg(&w.service.config)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("schema version 999"));
    let schema = std::process::Command::new(env!("CARGO_BIN_EXE_drive-service"))
        .arg("schema")
        .output()
        .unwrap();
    let text = String::from_utf8(schema.stdout).unwrap();
    let numbers: Vec<i32> = text
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect();
    assert!(numbers.len() == 2 && numbers[1] <= numbers[0], "{text}");
}
