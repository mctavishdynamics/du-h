//! The form of every refusal (ProtocolConventions.errors), reads of a
//! certain replica (TransferProtocol.readRange) and the second identity that
//! deletes at an S3 target. The tests with a service need
//! DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use common::*;
use drive_archive::layout;
use drive_archive::source::Source;
use drive_protocol::headers;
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
            skip("DRIVE_TEST_DATABASE_URL is not set");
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
        let token = format!("Bearer {}", w.idp.token("owner"));
        // The form of a signature is looked at before the body, and what it
        // proves only by the operation.
        let signed = |r: ureq::Request| {
            r.set("authorization", &token)
                .set(headers::DEVICE, &"00".repeat(16))
                .set(headers::TIME, &clock().to_string())
                .set(headers::NONCE, &"00".repeat(16))
                .set(headers::SIGNATURE, &drive_protocol::b64::encode(&[0; 64]))
        };
        // A body over its bound is refused by its length, before it is sent.
        let large = drive_archive::crypto::MAX_SEGMENT_CIPHERTEXT + 3 * 65536;
        let host = w.service.url.strip_prefix("http://").unwrap();
        let mut stream = std::net::TcpStream::connect(host).unwrap();
        write!(
            stream,
            "PUT /v1/uploads/00/segments/0?attempt=0&object=0&length=1&digest=0 HTTP/1.1\r\n\
             host: {host}\r\nconnection: close\r\ncontent-length: {large}\r\n\
             authorization: {token}\r\n{}: {}\r\n{}: {}\r\n{}: {}\r\n{}: {}\r\n\r\n",
            headers::DEVICE,
            "00".repeat(16),
            headers::TIME,
            clock(),
            headers::NONCE,
            "00".repeat(16),
            headers::SIGNATURE,
            drive_protocol::b64::encode(&[0; 64]),
        )
        .unwrap();
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");
        assert!(answer.contains("application/problem+json"), "{answer}");
        assert!(answer.contains("\"bodyTooLarge\""), "{answer}");
        // What does not parse before an operation sees it.
        let (status, code, _) =
            problem(signed(ureq::put(&url("/v1/uploads/00/segments/x"))).send_bytes(b"x"));
        assert_eq!((status, code.as_str()), (400, "badRequest"));
        // The refusals of the operations are as before, and the pages of
        // the browser client stay outside of the prefix.
        let (status, code, _) = problem(signed(ureq::get(&url("/v1/vaults/00/head"))).call());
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
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "a.bin", &sample(200_000, "a"));
    add_file(&mut s, "b.bin", &sample(100_000, "b"));
    let dev = device_store(&w, &s);
    until("the replica holds everything", || {
        let covered = dev.coverage(vault).unwrap();
        covered.targets.iter().all(|t| t.lag == 0)
    });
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
        // A deletion of several objects at once.
        Method::POST => {
            let list = String::from_utf8(body.to_vec()).unwrap();
            let mut done = String::new();
            for key in list.split("<Key>").skip(1) {
                let key = key.split_once("</Key>").unwrap().0;
                objects.remove(&format!("{path}/{key}"));
                done += &format!("<Deleted><Key>{key}</Key></Deleted>");
            }
            format!("<DeleteResult>{done}</DeleteResult>").into_response()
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
        let marked = drive_service::storage::open(&load(more).unwrap().targets[0]).unwrap();
        let target = marked.bare();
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
