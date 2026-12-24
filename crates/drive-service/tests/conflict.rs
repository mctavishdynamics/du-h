//! Two devices that change the same file at the same time, one with the
//! daemon and one with the browser module. Needs DRIVE_TEST_DATABASE_URL.

mod common;

use common::*;
use serde_json::{json, Value};

fn web(req: Value, input: &[u8]) -> (Value, Vec<u8>) {
    let (text, out) = drive_web::call_with(&req.to_string(), input, clock);
    let v: Value = serde_json::from_str(&text).unwrap();
    assert!(v.get("error").is_none(), "{req}: {v}");
    (v["ok"].clone(), out)
}

/// Begins an upload in the browser; its content is sent, and it waits.
fn begin(root: &Value, name: &str, data: &[u8]) -> Value {
    let u = web(
        json!({"op": "uploadStart", "id": root, "name": name, "size": data.len(), "mtimeMs": 0.0}),
        &[],
    )
    .0["upload"]
        .clone();
    let (signed, body) = web(json!({"op": "uploadSeal", "upload": u, "index": 0}), data);
    let mut req = ureq::request(
        signed["method"].as_str().unwrap(),
        signed["url"].as_str().unwrap(),
    );
    for (k, v) in signed["headers"].as_object().unwrap() {
        req = req.set(k, v.as_str().unwrap());
    }
    let receipt: Value =
        serde_json::from_str(&req.send_bytes(&body).unwrap().into_string().unwrap()).unwrap();
    web(
        json!({"op": "uploadConfirm", "upload": u, "index": 0, "receipt": receipt}),
        &[],
    );
    u
}

fn finish(upload: &Value) -> Value {
    web(
        json!({"op": "uploadFinish", "upload": upload, "collision": "newVersion"}),
        &[],
    )
    .0
}

#[test]
fn two_devices_that_change_one_file_keep_both_and_say_so() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let mut desk = Desk::new(&w);
    let f = desk.file("report.txt", b"one");
    desk.ok(&["upload", &f, "/", "--wait"]);
    let connect = json!({"op": "connect", "base": w.service.url, "token": w.idp.token("owner")});
    web(connect, &[]);
    let asked = web(json!({"op": "pair", "label": "a/b"}), &[]).0;
    let (request, code) = (
        asked["request"].as_str().unwrap(),
        asked["fingerprint"].as_str().unwrap(),
    );
    desk.ok(&[
        "approve",
        request,
        "--code",
        code,
        "--label",
        "a/b",
        "--capabilities",
        "read,contribute",
    ]);
    assert_eq!(web(json!({"op": "pairStatus"}), &[]).0["state"], "paired");
    let root = web(json!({"op": "vault"}), &[]).0["root"].clone();

    // What the folder shows on both: names, marks and contents.
    let list = |desk: &Desk| -> Vec<(String, bool, Vec<u8>)> {
        web(json!({"op": "refresh"}), &[]);
        let shown = web(json!({"op": "folder", "id": root}), &[]).0;
        // This reads the history again.
        desk.ok(&["devices"]);
        let theirs = desk
            .call(json!({"op": "view", "view": "folder", "params": {"id": root}}))
            .unwrap();
        let dl = desk.folder("dl");
        let one = |e: &Value| {
            let name = e["name"].as_str().unwrap().to_string();
            let to = std::path::Path::new(&dl).join(&name);
            let _ = std::fs::remove_file(&to);
            desk.ok(&["download", &format!("/{name}"), &dl, "--wait"]);
            (name, e["conflict"] == true, std::fs::read(to).unwrap())
        };
        let all: Vec<_> = shown["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(one)
            .collect();
        let marks = |v: &Value| -> Vec<Value> {
            let list = v["entries"].as_array().unwrap().iter();
            list.map(|e| json!([e["name"], e["conflict"]])).collect()
        };
        assert_eq!(marks(&shown), marks(&theirs));
        all
    };

    // Both start from the first version, and the desktop is done first.
    let theirs = begin(&root, "report.txt", b"browser");
    desk.file("report.txt", b"desktop");
    desk.ok(&["upload", &f, "/", "--on-collision", "version", "--wait"]);
    let done = finish(&theirs);
    let beside = done["conflict"]
        .as_str()
        .expect("the page is told")
        .to_string();
    assert!(
        beside.starts_with("report (conflict from a-b 20"),
        "{beside}"
    );
    let mut have = list(&desk);
    have.sort();
    assert_eq!(
        have,
        [
            (beside.clone(), true, b"browser".to_vec()),
            ("report.txt".into(), false, b"desktop".to_vec())
        ]
    );

    // A device that goes on from what it saw makes a version as always.
    let next = finish(&begin(&root, "report.txt", b"browser 2"));
    assert!(next["conflict"].is_null(), "{next}");
    assert_eq!(list(&desk).len(), 2);

    // The other way round, with a daemon that stops before it publishes.
    desk.d.restart("before-commit");
    desk.unlock();
    desk.file("report.txt", b"desktop 3");
    let job = desk.ok(&["upload", &f, "/", "--on-collision", "version"])["job"]
        .as_i64()
        .unwrap();
    desk.d.expect_exit();
    finish(&begin(&root, "report.txt", b"browser 3"));
    desk.d.restart("");
    desk.unlock();
    // The transfer keeps its own name and says the one that the file got.
    let done = desk.wait(job, "complete");
    assert_eq!(done["name"], "report.txt", "{done}");
    let have = list(&desk);
    assert_eq!(have.len(), 3, "{have:?}");
    let new = have.iter().find(|x| x.1 && x.0 != beside).unwrap();
    assert_eq!(done["conflict"], new.0.as_str(), "{done}");
    assert_eq!(new.2, b"desktop 3");
    assert!(have.contains(&("report.txt".into(), false, b"browser 3".to_vec())));

    // The mark is gone with the name.
    desk.ok(&["rename", &format!("/{beside}"), "other.txt"]);
    assert!(list(&desk).contains(&("other.txt".into(), false, b"browser".to_vec())));
}
