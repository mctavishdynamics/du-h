//! The form of every refusal (ProtocolConventions.errors), reads of a
//! certain replica (TransferProtocol.readRange), the second identity that
//! deletes at an S3 target, and a database of an older service. The tests
//! with a service need DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use common::*;
use drive_archive::layout;
use drive_archive::source::Source;
use drive_protocol as wire;
use drive_remote::RemoteStore;
use drive_service::config::Config;
use serde_json::Value;

fn problem(r: Result<ureq::Response, ureq::Error>) -> (u16, String, Option<String>) {
    let Err(ureq::Error::Status(status, r)) = r else {
        panic!("expected a refusal, got {r:?}");
    };
    assert_eq!(
        r.content_type(),
        "application/problem+json",
        "{status} {}",
        r.get_url()
    );
    let allow = r.header("allow").map(str::to_string);
    let body: Value = serde_json::from_str(&r.into_string().unwrap()).unwrap();
    assert!(!body["title"].as_str().unwrap().is_empty(), "{body}");
    assert_eq!(body["status"], status);
    (status, body["code"].as_str().unwrap().to_string(), allow)
}

#[test]
fn every_refusal_is_a_problem_with_a_code() {
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<p>the client</p>").unwrap();
    let pages = format!(
        "\n[web]\nroot = \"{}\"\npublic_url = \"{{url}}\"\nclient_id = \"drive-web\"\n",
        web.path().display()
    );
    for limits in ["", pages.as_str()] {
        let Some(w) = World::configured("", limits) else {
            eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
            return;
        };
        let url = |path: &str| format!("{}{path}", w.service.url);
        for path in ["/v1/nothing", "/v1/vaults/x/y/z", "/v1/"] {
            let (status, code, _) = problem(ureq::get(&url(path)).call());
            assert_eq!((status, code.as_str()), (404, "unknownOperation"), "{path}");
        }
        let (status, code, allow) = problem(ureq::delete(&url("/v1/protocol")).call());
        assert_eq!((status, code.as_str()), (405, "methodNotAllowed"));
        assert!(allow.unwrap().contains("GET"));
        // A segment body has a smaller bound than the others.
        let large = vec![0u8; drive_archive::crypto::MAX_SEGMENT_CIPHERTEXT + 3 * 65536];
        let path = "/v1/uploads/00/segments/0?attempt=0&object=0&length=1&digest=0";
        let (status, code, _) = problem(ureq::put(&url(path)).send_bytes(&large));
        assert_eq!((status, code.as_str()), (413, "bodyTooLarge"));
        // What does not parse before an operation sees it.
        let (status, code, _) = problem(ureq::put(&url("/v1/uploads/00/segments/x")).call());
        assert_eq!((status, code.as_str()), (400, "badRequest"));
        // The refusals of the operations are as before, and the pages of
        // the browser client stay outside of the prefix.
        let (status, code, _) = problem(ureq::get(&url("/v1/vaults/00/head")).call());
        assert_eq!((status, code.as_str()), (400, "badRequest"));
        if !limits.is_empty() {
            let page = ureq::get(&url("/folder/any")).call().unwrap();
            assert!(page.into_string().unwrap().contains("the client"));
        }
    }
}

#[test]
fn a_read_can_name_the_replica_that_answers() {
    let tmp = tempfile::tempdir().unwrap();
    let replica = tmp.path().join("replica");
    let extra = format!(
        "[[targets]]\nkind = \"server-local\"\nid = \"replica\"\nroot = \"{}\"\nreplica = true\n",
        replica.display()
    );
    let Some(w) = World::with_targets(&extra) else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "a.bin", &sample(200_000, "a"));
    add_file(&mut s, "b.bin", &sample(100_000, "b"));
    let dev = device_store(&w, &s);
    let end = Instant::now() + Duration::from_secs(30);
    while dev
        .coverage(vault)
        .unwrap()
        .targets
        .iter()
        .any(|t| t.lag > 0)
    {
        assert!(Instant::now() < end, "the replica did not catch up");
        std::thread::sleep(Duration::from_millis(100));
    }
    let source = dev.remote_source_of(vault).unwrap();
    let dir = format!("{}{}/", layout::OBJECTS_PREFIX, vault.hex());
    let large = |e: &fs::DirEntry| e.metadata().unwrap().len() > 150_000;
    let entry = fs::read_dir(w.target.join(&dir))
        .unwrap()
        .map(Result::unwrap)
        .find(large)
        .unwrap();
    let key = format!("{dir}{}", entry.file_name().to_str().unwrap());
    let good = fs::read(entry.path()).unwrap();
    let limit = 1 << 20;

    // The primary gives damaged bytes; the next holder has the right ones.
    let mut bad = good.clone();
    bad[1000] ^= 1;
    fs::write(entry.path(), &bad).unwrap();
    assert_eq!(source.get(&key, limit).unwrap().as_ref(), Some(&bad));
    let from = |n: u32| source.get_replica(&key, limit, n).unwrap();
    assert_eq!(from(0).as_ref(), Some(&bad));
    assert_eq!(from(1).as_ref(), Some(&good));
    assert_eq!(from(2), None);

    // Only targets that hold the object count.
    fs::remove_file(entry.path()).unwrap();
    assert_eq!(from(0).as_ref(), Some(&good));
    assert_eq!(from(1), None);

    // Past the last holder nothing matches, and a number is a number.
    let version = s.catalog.nodes[&s.resolve("/a.bin").unwrap()].versions[0].version_id;
    let object = drive_archive::Id::parse_hex(key.rsplit('/').next().unwrap()).unwrap();
    let path = RemoteStore::object_path(vault, version, object);
    let code =
        |n: &str| problem_code(dev.send::<Value>("GET", &format!("{path}&replica={n}"), &[]));
    assert_eq!(code("9"), "notFound");
    assert_eq!(code("-1"), "badRequest");
    // The records of the history come from the service alone.
    let record = &source.list(&layout::records_prefix(&vault)).unwrap()[0];
    assert!(source.get_replica(record, limit, 0).unwrap().is_some());
    assert!(source.get_replica(record, limit, 1).unwrap().is_none());
}

#[test]
fn a_database_of_an_older_service_migrates() {
    let Some(mut w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    s.mkdir("/Before").unwrap();
    w.service.stop();
    // The tables as the service before made them.
    for sql in [
        "ALTER TABLE reservations ADD COLUMN expected_versions JSONB NOT NULL DEFAULT '[]'",
        "ALTER TABLE reservations ALTER COLUMN expected_versions DROP DEFAULT",
        "ALTER TABLE extra_records DROP CONSTRAINT extra_records_kind",
        "ALTER TABLE extra_records ADD CONSTRAINT extra_records_kind_check \
         CHECK (kind IN ('snapshot', 'checkpoint'))",
        "ALTER TABLE upload_sessions DROP COLUMN settling",
        "DROP TABLE device_envelopes",
    ] {
        w.sql(sql);
    }
    // Twice, since each statement runs at every start.
    w.service.restart("");
    w.service.restart("");
    add_file(&mut s, "after.txt", b"after the update");
    let kinds: String = w.ask(
        "SELECT string_agg(pg_get_constraintdef(oid), ' ') FROM pg_constraint \
         WHERE conrelid = 'extra_records'::regclass AND contype = 'c'",
    );
    assert!(kinds.contains("envelope"), "{kinds}");
    // An update that fails goes back to a service that still writes it.
    w.sql(
        "INSERT INTO reservations (reservation_id, vault_id, operation_id, device_id, \
         predecessor_number, predecessor_digest, expected_versions, versions, state, expires_at) \
         SELECT '\\x01', vault_id, '\\x02', '\\x03', 1, '\\x04', '[]', '[]', 'released', now() \
         FROM vaults",
    );
    // A client from before still names the field.
    let (number, digest) = s.head();
    let body = serde_json::json!({
        "operationId": drive_archive::Id::random().hex(),
        "predecessorNumber": number,
        "predecessorDigest": digest.hex(),
        "expectedVersions": [],
        "versions": [],
    });
    let _: wire::Reserved = device_store(&w, &s)
        .send(
            "POST",
            &RemoteStore::path(&format!("/vaults/{vault}/reservations")),
            body.to_string().as_bytes(),
        )
        .unwrap();
}

/// A small S3 server that notes which access key each request used.
#[derive(Default)]
struct Bucket {
    objects: Mutex<BTreeMap<String, Bytes>>,
    seen: Mutex<Vec<(Method, String)>>,
}

async fn s3(State(b): State<Arc<Bucket>>, headers: HeaderMap, request: Request) -> Response {
    let auth = headers[header::AUTHORIZATION].to_str().unwrap();
    let access = auth
        .split_once("Credential=")
        .and_then(|(_, r)| r.split('/').next())
        .unwrap()
        .to_string();
    let (method, path) = (request.method().clone(), request.uri().path().to_string());
    b.seen.lock().unwrap().push((method.clone(), access));
    let body = axum::body::to_bytes(request.into_body(), 1 << 24)
        .await
        .unwrap();
    let mut objects = b.objects.lock().unwrap();
    let facts = [
        (header::ETAG, "\"1\"".to_string()),
        (
            header::LAST_MODIFIED,
            "Thu, 01 Jan 2026 00:00:00 GMT".to_string(),
        ),
    ];
    match method {
        Method::PUT => {
            objects.insert(path, body);
            (facts, "").into_response()
        }
        Method::DELETE => {
            objects.remove(&path);
            StatusCode::NO_CONTENT.into_response()
        }
        _ => match objects.get(&path) {
            Some(o) => (facts, o.clone()).into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        },
    }
}

#[test]
fn only_deletions_use_the_identity_that_deletes() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let bucket = Arc::new(Bucket::default());
    let app = axum::Router::new().fallback(s3).with_state(bucket.clone());
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let addr = listener.local_addr().unwrap();
    rt.spawn(async move { axum::serve(listener, app).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let secret = tmp.path().join("delete-secret");
    fs::write(&secret, "delete/secret\n").unwrap();
    let load = |more: &str| {
        let path = tmp.path().join("service.toml");
        fs::write(
            &path,
            format!(
                "listen = \"127.0.0.1:0\"\ndatabase = \"postgres://none\"\n[identity]\n\
                 issuer = \"https://id.example\"\naudience = \"drive\"\n[[targets]]\n\
                 kind = \"s3\"\nid = \"s3\"\nendpoint = \"http://{addr}\"\nregion = \"us-east-1\"\n\
                 bucket = \"b\"\naccess_key = \"ORDINARY\"\nsecret_key = \"ordinary/secret\"\n{more}"
            ),
        )
        .unwrap();
        Config::load(&path)
    };
    let used = |more: &str| {
        let target = drive_service::storage::open(&load(more).unwrap().targets[0]).unwrap();
        bucket.seen.lock().unwrap().clear();
        let key = "archive/objects/00/11";
        rt.block_on(async {
            target
                .write_new(key, Bytes::from_static(b"bytes"))
                .await
                .unwrap();
            assert!(target.stat(key).await.unwrap().is_some());
            assert!(target.read(key, 100).await.unwrap().is_some());
            target.delete_exact_replica(key, None).await.unwrap();
            assert!(target.stat(key).await.unwrap().is_none());
        });
        let mut deletes = Vec::new();
        let mut others = Vec::new();
        for (m, access) in bucket.seen.lock().unwrap().iter() {
            // Deletions of several objects at once are posts.
            let deleting = *m == Method::DELETE || *m == Method::POST;
            if deleting { &mut deletes } else { &mut others }.push(access.clone());
        }
        assert!(others.len() >= 4);
        others.dedup();
        (deletes, others)
    };
    let second = format!(
        "delete_access_key = \"DELETER\"\ndelete_secret_key = {{ file = \"{}\" }}\n",
        secret.display()
    );
    assert_eq!(
        used(&second),
        (vec!["DELETER".into()], vec!["ORDINARY".into()])
    );
    assert_eq!(used(""), (vec!["ORDINARY".into()], vec!["ORDINARY".into()]));
    let half = load("delete_access_key = \"DELETER\"\n").unwrap_err();
    assert!(half.contains("belong together"), "{half}");
}
