//! The JSON call interface of the browser build, run natively.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde_json::{json, Value};

fn clock() -> u64 {
    1_700_000_000
}

fn call(req: Value) -> Value {
    serde_json::from_str(&drive_web::call(&req.to_string(), clock)).unwrap()
}

fn ok(req: Value) -> Value {
    let a = call(req);
    assert!(a.get("error").is_none(), "{a}");
    a["ok"].clone()
}

fn err(req: Value) -> (String, String) {
    let a = call(req);
    let e = &a["error"];
    assert!(!e.is_null(), "expected an error: {a}");
    (
        e["kind"].as_str().unwrap().into(),
        e["message"].as_str().unwrap().into(),
    )
}

#[test]
fn a_browser_vault_round_trips() {
    ok(json!({"op": "create", "label": "test", "segmentBytes": 16384, "windowBytes": 4096}));
    let kit = ok(json!({"op": "exportKit", "passphrase": "correct horse", "workFactor": 10}))
        ["text"]
        .as_str()
        .unwrap()
        .to_string();
    // Until it is verified, the kit can be saved again, for a lost download.
    ok(json!({"op": "exportKit", "passphrase": "correct horse", "workFactor": 10}));

    // A wrong passphrase leaves recovery not ready.
    let (kind, _) = err(json!({"op": "verifyKit", "kit": kit, "passphrase": "wrong"}));
    assert_eq!(kind, "wrong-key");
    assert_eq!(ok(json!({"op": "status"}))["recovery"], "kit-exported");
    ok(json!({"op": "verifyKit", "kit": kit, "passphrase": "correct horse"}));
    assert_eq!(ok(json!({"op": "status"}))["recovery"], "recovery-ready");
    assert_eq!(
        err(json!({"op": "exportKit"})).0,
        "invalid",
        "no kit after verification"
    );

    let big: Vec<u8> = (0..50_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let r = ok(json!({"op": "upload", "entries": [
        {"path": "A", "dir": true},
        {"path": "A/big.bin", "data": B64.encode(&big), "mtimeNs": 5},
        {"path": "A/x.txt", "data": B64.encode(b"x"), "mtimeNs": 6},
    ]}));
    assert_eq!(r["files"], 2);
    assert_eq!(r["folders"], 1);

    // A name that the vault rules refuse stops the upload.
    let (_, m) = err(json!({"op": "upload", "entries": [{"path": "bad\u{0}", "data": ""}]}));
    assert!(m.contains("preflight"), "{m}");
    // A child listed before its folder is refused.
    let (_, m) = err(json!({"op": "upload", "entries": [{"path": "B/y", "data": ""}]}));
    assert!(m.contains("before its folder"), "{m}");

    ok(json!({"op": "rename", "path": "/A/x.txt", "newName": "y.txt"}));
    ok(json!({"op": "trash", "path": "/A/y.txt"}));

    let objects = ok(json!({"op": "objects"}));
    let read =
        ok(json!({"op": "read", "kit": kit, "passphrase": "correct horse", "objects": objects}));
    assert_eq!(read["findings"], json!([]));
    let files = read["files"].as_array().unwrap();
    let digest = |p: &str| {
        files
            .iter()
            .find(|f| f["path"] == p)
            .unwrap_or_else(|| panic!("{p} in {files:?}"))["digest"]
            .clone()
    };
    assert_eq!(
        digest("/A/big.bin"),
        blake3::hash(&big).to_hex().to_string()
    );
    assert_eq!(digest("/A/y.txt"), blake3::hash(b"x").to_hex().to_string());

    // A changed object is damaged ciphertext in the browser reader.
    let mut damaged = objects.as_object().unwrap().clone();
    let key = damaged
        .keys()
        .find(|k| k.contains("/objects/"))
        .unwrap()
        .clone();
    let mut bytes = B64.decode(damaged[&key].as_str().unwrap()).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    damaged.insert(key, Value::String(B64.encode(&bytes)));
    // The damaged object may be the probe's, so the system area is read too.
    let read = ok(json!({
        "op": "read", "kit": kit, "passphrase": "correct horse",
        "objects": damaged, "includeSystem": true,
    }));
    let errors: Vec<_> = read["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["error"]["finding"].as_str())
        .collect();
    assert_eq!(errors, ["damaged-ciphertext"]);

    // The sealed state reopens the device on a copy of the store.
    let sealed =
        ok(json!({"op": "sealState", "passphrase": "unlock", "workFactor": 10}))["state"].clone();
    let reopened =
        ok(json!({"op": "open", "state": sealed, "passphrase": "unlock", "objects": objects}));
    assert_eq!(reopened["vaultId"], ok(json!({"op": "status"}))["vaultId"]);
}

#[test]
fn requests_that_are_not_understood_are_errors() {
    assert_eq!(err(json!({"op": "nope"})).0, "invalid");
    let a: Value = serde_json::from_str(&drive_web::call("not json", clock)).unwrap();
    assert_eq!(a["error"]["kind"], "invalid");
    let read = ok(json!({"op": "read", "kit": "not a kit", "objects": {}}));
    assert_eq!(read["findings"][0]["finding"], "wrong-key");
}
