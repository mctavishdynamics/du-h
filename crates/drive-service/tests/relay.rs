//! The relay and publication against a real PostgreSQL. The tests run when
//! `DRIVE_TEST_DATABASE_URL` names a database that may create databases,
//! such as `postgres://postgres:dev@127.0.0.1:55432/postgres`; each test
//! uses a fresh database. A mock identity provider signs the account
//! sessions.

use std::fs;
use std::net::TcpListener as StdListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_archive::crypto::SigningKey;
use drive_archive::model::{OpKind, Operation, Revision};
use drive_archive::{Digest, Id};
use drive_client::{create_vault, Session, Store};
use drive_protocol as wire;
use drive_remote::{Backoff, Failure, RemoteStore, VaultStore};
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde_json::json;

const AUDIENCE: &str = "drive-test";

fn admin_url() -> Option<String> {
    std::env::var("DRIVE_TEST_DATABASE_URL").ok()
}

/// A fresh database on the test server.
fn fresh_database(rt: &tokio::runtime::Runtime, admin: &str) -> String {
    let name = format!("drive_test_{}", Id::random().hex());
    rt.block_on(async {
        let pool = sqlx::PgPool::connect(admin).await.expect("test database");
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&pool)
            .await
            .expect("create database");
    });
    let base = admin.rsplit_once('/').expect("a database URL").0;
    format!("{base}/{name}")
}

/// An identity provider that serves one Ed25519 key and signs tokens.
struct Idp {
    issuer: String,
    key: SigningKey,
}

impl Idp {
    fn start(rt: &tokio::runtime::Runtime) -> Self {
        let key = SigningKey::generate();
        let listener = StdListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let x = base64_url(&key.public());
        let jwks = json!({"keys": [{"kty": "OKP", "crv": "Ed25519", "x": x, "kid": "k1", "alg": "EdDSA", "use": "sig"}]});
        rt.spawn(async move {
            let app = axum::Router::new().route(
                "/jwks",
                axum::routing::get(move || {
                    let j = jwks.clone();
                    async move { axum::Json(j) }
                }),
            );
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            issuer: format!("http://{addr}"),
            key,
        }
    }

    fn token(&self, subject: &str) -> String {
        // PKCS#8 v1 of an Ed25519 seed.
        let mut der = hex::decode("302e020100300506032b657004220420").unwrap();
        der.extend_from_slice(&*self.key.seed());
        let mut header = Header::new(Algorithm::EdDSA);
        header.kid = Some("k1".into());
        let now = drive_service::now();
        let claims = json!({"iss": self.issuer, "sub": subject, "aud": AUDIENCE, "iat": now, "exp": now + 3600});
        encode(&header, &claims, &EncodingKey::from_ed_der(&der)).unwrap()
    }
}

fn base64_url(bytes: &[u8]) -> String {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    URL_SAFE_NO_PAD.encode(bytes)
}

fn config_text(listen: &str, db: &str, idp: &Idp, root: &Path) -> String {
    format!(
        "listen = \"{listen}\"\ndatabase = \"{db}\"\n\n[identity]\nissuer = \"{iss}\"\naudience = \"{AUDIENCE}\"\njwks_uri = \"{iss}/jwks\"\n\n[[targets]]\nkind = \"server-local\"\nid = \"local-1\"\nroot = \"{root}\"\n\n[limits]\nreservation_seconds = 2\n",
        iss = idp.issuer,
        root = root.display()
    )
}

fn free_port() -> u16 {
    StdListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The service as a child process, so that a test can kill it.
struct Service {
    child: Child,
    url: String,
    config: PathBuf,
    log: PathBuf,
}

impl Service {
    fn spawn(config: &Path, url: &str, log: &Path, faults: &str) -> Self {
        let out = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_drive-service"))
            .arg("--config")
            .arg(config)
            .env("DRIVE_FAULT_POINTS", faults)
            .env("RUST_LOG", "warn")
            .stdout(Stdio::null())
            .stderr(out)
            .spawn()
            .expect("the service binary");
        let s = Self {
            child,
            url: url.into(),
            config: config.into(),
            log: log.into(),
        };
        s.wait_ready();
        s
    }

    fn wait_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if ureq::get(&format!("{}/healthz", self.url)).call().is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!(
            "the service did not start:\n{}",
            fs::read_to_string(&self.log).unwrap_or_default()
        );
    }

    /// Waits until the process ended by itself, at a fault point.
    fn expect_exit(&mut self) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code().unwrap_or(-1);
            }
            assert!(
                Instant::now() < deadline,
                "the service did not stop at the fault point"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn restart(&mut self, faults: &str) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        *self = Service::spawn(
            &self.config.clone(),
            &self.url.clone(),
            &self.log.clone(),
            faults,
        );
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One test: a database, an identity provider, a service and a target.
struct World {
    _rt: tokio::runtime::Runtime,
    idp: Idp,
    dir: tempfile::TempDir,
    target: PathBuf,
    service: Service,
}

impl World {
    fn new() -> Option<Self> {
        let admin = admin_url()?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let db = fresh_database(&rt, &admin);
        let idp = Idp::start(&rt);
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let port = free_port();
        let url = format!("http://127.0.0.1:{port}");
        let config = dir.path().join("service.toml");
        fs::write(
            &config,
            config_text(&format!("127.0.0.1:{port}"), &db, &idp, &target),
        )
        .unwrap();
        let service = Service::spawn(&config, &url, &dir.path().join("service.log"), "");
        Some(Self {
            _rt: rt,
            idp,
            dir,
            target,
            service,
        })
    }

    fn store(&self, subject: &str) -> RemoteStore {
        let mut s = RemoteStore::new(&self.service.url, &self.idp.token(subject));
        s.backoff = Backoff {
            base: Duration::from_millis(50),
            cap: Duration::from_millis(500),
            attempts: 3,
        };
        s
    }
}

fn clock() -> u64 {
    drive_service::now()
}

/// Creates a vault through the service and opens a session of its device.
fn new_vault(w: &World) -> (Session, drive_archive::kit::Kit, Id) {
    let created = create_vault(&w.store("owner"), "test device", clock).expect("vault creation");
    let state = created.state;
    let vault = state.vault();
    let seed: [u8; 32] = hex::decode(&state.device_seed).unwrap().try_into().unwrap();
    let store = VaultStore {
        remote: w.store("owner").with_device(state.device(), &seed),
        vault,
    };
    let mut session = Session::open(Arc::new(store), state, clock).expect("open session");
    session.segment_bytes = 1024 * 1024;
    session.window_bytes = 64 * 1024;
    (session, created.kit, vault)
}

/// A store of the vault's device, for raw requests.
fn device_store(w: &World, session: &Session) -> RemoteStore {
    let seed: [u8; 32] = hex::decode(&session.state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    w.store("owner").with_device(session.state.device(), &seed)
}

fn add_file(session: &mut Session, name: &str, data: &[u8]) {
    let staged = session
        .stage_bytes(data, 1_700_000_000_000_000_000, name)
        .expect("stage");
    let id = Id::random();
    let mut op = Operation::new(OpKind::CreateFile, id);
    op.parent_id = Some(session.state.root());
    op.name = Some(name.as_bytes().to_vec());
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    session.commit(vec![op], &[staged]).expect("commit");
}

fn sample(len: usize, marker: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut x: u32 = 7;
    while out.len() < len {
        out.extend_from_slice(marker.as_bytes());
        for _ in 0..61 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            out.push((x >> 16) as u8);
        }
    }
    out.truncate(len);
    out
}

fn reader() -> PathBuf {
    let dir = Path::new(env!("CARGO_BIN_EXE_drive-service"))
        .parent()
        .unwrap()
        .to_path_buf();
    let bin = dir.join("drive-recover");
    if !bin.exists() {
        let status = Command::new(env!("CARGO"))
            .args([
                "build",
                "-q",
                "-p",
                "drive-recover",
                "--bin",
                "drive-recover",
            ])
            .status()
            .unwrap();
        assert!(status.success());
    }
    bin
}

/// Restores the vault from the recovery root alone, with the kit, and
/// returns the restored bytes of `name`.
fn restore_from_root(w: &World, kit: &drive_archive::kit::Kit, name: &str) -> Vec<u8> {
    let kit_path = w
        .dir
        .path()
        .join(format!("vault-{}.kit", Id::random().hex()));
    fs::write(&kit_path, kit.render(None, None)).unwrap();
    let out = w.dir.path().join(format!("restore-{}", Id::random().hex()));
    let result = Command::new(reader())
        .arg("restore")
        .arg("--key-file")
        .arg(&kit_path)
        .arg("--source")
        .arg(&w.target)
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "the reader failed: {}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    fs::read(out.join(name)).expect("restored file")
}

fn every_stored_byte(root: &Path) -> Vec<u8> {
    let mut all = Vec::new();
    fn walk(dir: &Path, all: &mut Vec<u8>) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, all);
            } else {
                all.extend(fs::read(&p).unwrap());
            }
        }
    }
    walk(root, &mut all);
    all
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn problem_code<T: std::fmt::Debug>(r: Result<T, Failure>) -> String {
    match r {
        Err(Failure::Problem(p)) => p.code,
        other => panic!("expected a problem, got {other:?}"),
    }
}

#[test]
fn relay_round_trip_restores_from_the_recovery_root() {
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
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
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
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
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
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
