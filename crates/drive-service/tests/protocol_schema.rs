//! The published schema of the protocol against the clients and the service.
//! `web_app` does the same with a real browser. Needs
//! DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::collections::BTreeSet;
use std::fs;

use common::schema::{check, hold_against, published};
use common::*;
use serde_json::json;

#[test]
fn the_command_line_and_the_service_keep_to_the_schema() {
    let Some((w, seen)) = World::watched("") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let desk = Desk::new(&w);
    let file = desk.file("a.txt", b"some words");
    desk.ok(&["mkdir", "/One"]);
    desk.ok(&["upload", &file, "/One", "--wait"]);
    desk.ok(&["storage"]);
    desk.ok(&["devices"]);
    desk.refused(&["ls", "/nowhere"]);
    desk.ok(&["trash", "/One/a.txt"]);
    let session = desk.session(&w);
    let (dev, vault) = (device_store(&w, &session), session.state.vault());
    dev.usage(vault).unwrap();
    dev.coverage(vault).unwrap();
    // A refusal has its form too.
    dev.start_upload(vault, drive_archive::Id::random(), &[1 << 50])
        .unwrap_err();
    let done = hold_against(&seen);
    for op in [
        "post /v1/vaults",
        "post /v1/vaults/{vault}/commits",
        "post /v1/vaults/{vault}/uploads",
        "put /v1/uploads/{session}/segments/{index}",
        "post /v1/uploads/{session}/manifest",
        "get /v1/vaults/{vault}/coverage",
    ] {
        assert!(done.contains(op), "{op} was not asked: {done:#?}");
    }
}

/// The service has every operation of the schema and no other.
#[test]
fn the_service_has_the_operations_of_the_schema() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let r = ureq::get(&format!("{}/v1/schema", w.service.url)).call();
    let r = r.expect("the schema needs no sign-in");
    assert_eq!(r.header("content-type"), Some("application/json"));
    let served: serde_json::Value = serde_json::from_str(&r.into_string().unwrap()).unwrap();
    assert_eq!(served, published());

    let mut named = BTreeSet::new();
    for (path, methods) in served["paths"].as_object().unwrap() {
        for method in methods.as_object().unwrap().keys() {
            let address = path.replace(['{', '}'], "");
            let url = format!("{}{address}", w.service.url);
            let status = match ureq::request(&method.to_uppercase(), &url).call() {
                Ok(r) => r.status(),
                Err(ureq::Error::Status(s, _)) => s,
                Err(e) => panic!("{method} {path}: {e}"),
            };
            assert!([200, 401].contains(&status), "{method} {path}: {status}");
            named.insert(format!("{method} {path}"));
        }
    }
    // The routes as the program lists them.
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src/");
    let mut routed = BTreeSet::new();
    for file in ["lib.rs", "web.rs"] {
        let text = fs::read_to_string(format!("{src}{file}")).unwrap();
        for route in text.split(".route(").skip(1) {
            let route = route.trim_start();
            let Some((path, rest)) = route.strip_prefix('"').and_then(|r| r.split_once('"')) else {
                continue;
            };
            // The last two are for programs of the server and not for a client.
            if [
                "/auth/",
                "/healthz",
                "/readyz",
                "/conversion-objects/",
                "/fetch-objects/",
            ]
            .iter()
            .any(|p| path.starts_with(p))
            {
                continue;
            }
            for method in ["get", "post", "put", "delete", "patch"] {
                let own = rest.split(";\n").next().unwrap();
                let calls =
                    |m: &str| own.contains(&format!(" {m}(")) || own.contains(&format!(".{m}("));
                if calls(method) {
                    routed.insert(format!("{method} /v1{path}"));
                }
            }
        }
    }
    assert_eq!(named, routed);
}

/// The test itself finds what is wrong.
#[test]
fn what_differs_from_the_schema_is_found() {
    let doc = published();
    let start = json!({ "$ref": "#/components/schemas/StartUpload" });
    let good = json!({ "operationId": "ab", "bounds": [1, 2], "route": "relay" });
    check(&doc, &start, &good, "").unwrap();
    for (name, value, why) in [
        ("bounds", json!(["1"]), "another type"),
        ("bounds", json!([-1]), "out of bounds"),
        ("size", json!(1), "size is not in the schema"),
        ("targets", json!(null), "another type"),
    ] {
        let mut bad = good.clone();
        bad[name] = value;
        let e = check(&doc, &start, &bad, "").unwrap_err();
        assert!(e.contains(why), "{e}");
    }
    let mut bad = good;
    bad.as_object_mut().unwrap().remove("route");
    let e = check(&doc, &start, &bad, "").unwrap_err();
    assert!(e.contains("lacks route"), "{e}");
}
