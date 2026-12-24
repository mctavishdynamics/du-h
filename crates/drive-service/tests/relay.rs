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

/// The next revision of a vault, which makes a folder and names manifests.
fn folder_revision(
    session: &Session,
    reservation: &drive_client::store::Reservation,
    name: &[u8],
    manifests: Vec<Digest>,
) -> Revision {
    let (number, predecessor) = session.head();
    let mut op = Operation::new(OpKind::CreateFolder, Id::random());
    op.parent_id = Some(session.state.root());
    op.name = Some(name.to_vec());
    let body = drive_archive::model::RevisionBody {
        operations: vec![op],
        storage_roots: vec![],
    };
    Revision {
        vault_id: session.state.vault(),
        revision_id: Id::random(),
        number: number + 1,
        predecessor,
        operation_ids: vec![reservation.operation_id],
        reservation_id: reservation.reservation_id,
        signer_device: session.state.device(),
        scope_id: session.state.scope(),
        access_epoch: session.state.access_epoch,
        recovery_epoch: session.state.recovery_epoch,
        manifest_digests: manifests,
        authority: vec![],
        catalog_keys: vec![],
        continuation: None,
        created_at: clock(),
        body: drive_archive::crypto::seal(&body.encode(), &[&session.keys.catalog.recipient()]),
    }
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
            abandoned: None,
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
    let bytes = folder_revision(&session, &reservation, b"folder", vec![]);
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

/// A commit whose client goes away while the database stores it counts, and
/// the next change of the vault builds on it.
#[test]
fn a_commit_whose_client_left_does_not_stall_the_vault() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (session, _kit, vault) = new_vault(&w);
    slow_commits(&w);
    let mut leaving = session_at(&w, &session, &leaving_client(&w, "/commits "));
    leaving.mkdir("/lost answer").unwrap_err();
    // This one arrives while the database is still at work.
    let dev = device_store(&w, &session);
    dev.head(vault).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let head = loop {
        let head = dev.head(vault).unwrap().visible.unwrap();
        if head.number == 2 {
            break head;
        }
        assert!(Instant::now() < deadline, "the commit is lost");
        std::thread::sleep(Duration::from_millis(200));
    };
    dev.reserve(vault, 2, Digest::parse_hex(&head.digest).unwrap(), &[])
        .expect("a reservation on the visible head");
}

/// A stranger is refused before the service reads a body.
#[test]
fn a_body_without_a_session_is_never_held() {
    use std::io::{Read, Write};
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let host = w.service.url.strip_prefix("http://").unwrap();
    let vault = Id::random();
    let mut open = Vec::new();
    for i in 0..20 {
        // With a session but no device, the answer is the same.
        let session = match i % 2 {
            0 => String::new(),
            _ => format!("authorization: Bearer {}\r\n", w.idp.token("owner")),
        };
        let mut c = std::net::TcpStream::connect(host).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(
            c,
            "POST /v1/vaults/{vault}/commits HTTP/1.1\r\nhost: x\r\n{session}content-length: 62914560\r\n\r\n"
        )
        .unwrap();
        let mut buf = [0u8; 4096];
        let n = c.read(&mut buf).unwrap();
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        assert!(text.starts_with("HTTP/1.1 401"), "{text}");
        open.push(c);
    }
    let part = vec![b'x'; 1 << 20];
    for c in &mut open {
        for _ in 0..59 {
            c.write_all(&part).unwrap();
        }
    }
    let status = std::fs::read_to_string(format!("/proc/{}/status", w.service.child.id())).unwrap();
    let kib: u64 = status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|l| l.trim().strip_suffix(" kB"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(kib < 100 * 1024, "the service holds {kib} KiB");
}

/// No request deletes old nonces, and the worker finds them by an index.
#[test]
fn old_nonces_go_without_a_scan() {
    let Some(mut w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (session, _kit, vault) = new_vault(&w);
    w.sql(
        "INSERT INTO device_nonces SELECT '\\x00', int8send(n), now() + interval '1 hour' \
         FROM generate_series(1, 100000) n",
    );
    w.sql("INSERT INTO device_nonces VALUES ('\\x01', '\\x01', now() - interval '1 second')");
    w.sql("ANALYZE device_nonces");
    let old = "SELECT count(*) FROM device_nonces WHERE expires_at < now()";
    device_store(&w, &session).head(vault).unwrap();
    assert_eq!(query(&w, old), "1", "a request leaves old nonces alone");
    w._rt.block_on(async {
        let pool = sqlx::PgPool::connect(&w.db).await.unwrap();
        let plan: Vec<String> =
            sqlx::query_scalar("EXPLAIN DELETE FROM device_nonces WHERE expires_at < now()")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert!(
            plan.join("\n").contains("device_nonces_by_expiry"),
            "{plan:?}"
        );
    });
    w.service.restart("");
    let deadline = Instant::now() + Duration::from_secs(10);
    while query(&w, old) != "0" {
        assert!(Instant::now() < deadline, "the old nonce stays");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Thousands of files in one change cost a few queries, not one each.
#[test]
fn a_change_of_thousands_of_files_is_quick() {
    let Some(w) = World::configured("", "reservation_seconds = 60\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (session, _kit, vault) = new_vault(&w);
    let device = session.state.device();
    w.sql(&format!(
        "WITH s AS (INSERT INTO upload_sessions (session_id, vault_id, operation_id, device_id, \
             bounds, target_id, state) \
           VALUES ('\\x01', '\\x{vault}', '\\x01', '\\x{device}', '{{}}', 'local-1', 'open')) \
         INSERT INTO manifests (vault_id, digest, version_id, session_id, record_key, stored_bytes, segments) \
           SELECT '\\x{vault}', sha256(int8send(n)), substr(sha256(int8send(n)), 1, 16), '\\x01', \
             'archive/records/x/' || n, 0, '[]' FROM generate_series(1, 5000) n"
    ));
    let digests: Vec<Digest> = query(
        &w,
        "SELECT string_agg(encode(digest, 'hex'), ',') FROM manifests",
    )
    .split(',')
    .map(|d| Digest::parse_hex(d).unwrap())
    .collect();
    let versions: Vec<Id> = digests
        .iter()
        .map(|d| Id::from_slice(&d.0[..16]).unwrap())
        .collect();
    let dev = device_store(&w, &session);
    let (number, head) = session.head();

    // What is missing is still named, and alone.
    let absent = Id::random();
    let mut more = versions.clone();
    more.insert(2500, absent);
    let body = serde_json::to_vec(&wire::Reserve {
        operation_id: Id::random().hex(),
        predecessor_number: number,
        predecessor_digest: head.hex(),
        abandoned: None,
        versions: more.iter().map(Id::hex).collect(),
    })
    .unwrap();
    let path = RemoteStore::path(&format!("/vaults/{vault}/reservations"));
    match dev.send::<wire::Reserved>("POST", &path, &body) {
        Err(drive_remote::Failure::Problem(p)) => {
            assert_eq!(p.code, "missingReceipts");
            assert_eq!(p.extra["versions"], serde_json::json!([absent.hex()]));
        }
        other => panic!("{other:?}"),
    }

    let start = Instant::now();
    let reservation = dev.reserve(vault, number, head, &versions).unwrap();
    let reserved = start.elapsed();
    let bytes =
        folder_revision(&session, &reservation, b"many", digests).seal(&session.keys.device);
    let start = Instant::now();
    dev.publish(vault, &reservation, &bytes).unwrap();
    let took = reserved + start.elapsed();
    eprintln!("5000 files: {took:?}");
<<<<<<< HEAD
    // Far below what a query for each file takes, also on a busy computer.
=======
    // Half a second alone; the machine of the tests has other work too.
>>>>>>> milestone-4-web
    assert!(took < Duration::from_secs(2), "{took:?}");
}

/// Requests in quick succession leave the notes of the last one alone.
#[test]
fn not_every_request_writes_when_a_device_was_seen() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (session, _kit, vault) = new_vault(&w);
    let dev = device_store(&w, &session);
    let seen = "SELECT last_seen FROM devices_seen";
    dev.head(vault).unwrap();
    let before = query(&w, seen);
    for _ in 0..50 {
        dev.head(vault).unwrap();
    }
    assert_eq!(query(&w, seen), before);
    w.sql("UPDATE devices_seen SET last_seen = now() - interval '2 minutes'");
    let old = query(&w, seen);
    dev.head(vault).unwrap();
    assert_ne!(query(&w, seen), old);
}

/// Without a named owner, the first account that creates a vault is it.
#[test]
fn a_second_account_creates_no_vault() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    new_vault(&w);
    let refused = match drive_client::create_vault(&w.store("someone else"), "theirs", clock) {
        Ok(_) => panic!("another account created a vault"),
        Err(e) => e.message,
    };
    assert!(refused.contains("accountDenied"), "{refused}");
    new_vault(&w);
}
