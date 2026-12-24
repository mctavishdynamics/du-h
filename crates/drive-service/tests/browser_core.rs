//! The browser module against the service, run natively over its JSON
//! interface: creation, the kit, uploads whose segments the caller sends,
//! a resumed upload, collisions, verified reads, versions, trash, search,
//! previews and pairing of a second browser. Each thread is one page.
//! Needs DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::io::Read;

use base64::Engine;
use common::*;
use drive_archive::kit::{Kit, KitFile};
use serde_json::{json, Value};

fn try_call(req: Value, input: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let (text, out) = drive_web::call_with(&req.to_string(), input, clock);
    let v: Value = serde_json::from_str(&text).unwrap();
    match v.get("error") {
        Some(e) => Err(e["message"].as_str().unwrap().to_string()),
        None => Ok((v["ok"].clone(), out)),
    }
}

fn call(req: Value) -> Value {
    try_call(req.clone(), &[])
        .unwrap_or_else(|e| panic!("{req}: {e}"))
        .0
}

/// Sends a request that the module signed, as the page does.
fn send(signed: &Value, body: &[u8]) -> Vec<u8> {
    let method = signed["method"].as_str().unwrap();
    let mut req = ureq::request(method, signed["url"].as_str().unwrap());
    for (k, v) in signed["headers"].as_object().unwrap() {
        req = req.set(k, v.as_str().unwrap());
    }
    let resp = if method == "GET" {
        req.call()
    } else {
        req.send_bytes(body)
    };
    let resp = resp.unwrap_or_else(|e| match e {
        ureq::Error::Status(s, r) => panic!("{s}: {}", r.into_string().unwrap_or_default()),
        other => panic!("{other}"),
    });
    let mut out = Vec::new();
    resp.into_reader().read_to_end(&mut out).unwrap();
    out
}

const SEG: usize = 8 << 20;

fn seal_and_send(upload: &str, index: usize, plain: &[u8]) -> Vec<u8> {
    let (signed, body) = try_call(
        json!({"op": "uploadSeal", "upload": upload, "index": index}),
        plain,
    )
    .unwrap();
    assert!(
        !contains(&body, &plain[..plain.len().min(32)]),
        "a segment left in the clear"
    );
    // The first attempt is lost; the same bytes go with a fresh signature.
    let again = call(json!({"op": "uploadSign", "upload": upload, "index": index}));
    assert_eq!(signed["url"], again["url"]);
    assert_ne!(signed["headers"], again["headers"]);
    let receipt: Value = serde_json::from_slice(&send(&again, &body)).unwrap();
    try_call(
        json!({"op": "uploadConfirm", "upload": upload, "index": index, "receipt": receipt}),
        &[],
    )
    .unwrap()
    .1
}

fn upload(folder: &str, name: &str, data: &[u8], collision: &str) -> Result<Value, String> {
    let u = call(
        json!({"op": "uploadStart", "id": folder, "name": name, "size": data.len(), "mtimeMs": 1700000000000.0}),
    );
    let id = u["upload"].as_str().unwrap();
    for (i, chunk) in data.chunks(SEG).enumerate() {
        seal_and_send(id, i, chunk);
    }
    try_call(
        json!({"op": "uploadFinish", "upload": id, "collision": collision}),
        &[],
    )
    .map(|x| x.0)
}

fn read(id: &str, version: Option<&str>) -> Vec<u8> {
    let with = |mut v: Value| {
        v["id"] = json!(id);
        if let Some(x) = version {
            v["version"] = json!(x);
        }
        v
    };
    let plan = call(with(json!({"op": "readPlan"})));
    let mut out = Vec::new();
    for i in 0..plan["segments"].as_array().unwrap().len() {
        let signed = call(with(json!({"op": "segmentRequest", "index": i})));
        let object = send(&signed, &[]);
        // A changed byte never opens.
        let mut bad = object.clone();
        let mid = bad.len() / 2;
        bad[mid] ^= 1;
        assert!(try_call(with(json!({"op": "segmentOpen", "index": i})), &bad).is_err());
        out.extend(
            try_call(with(json!({"op": "segmentOpen", "index": i})), &object)
                .unwrap()
                .1,
        );
    }
    out
}

fn names(folder: &Value) -> Vec<String> {
    folder["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_browser_uses_a_vault_behind_the_service() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let connect = json!({"op": "connect", "base": w.service.url, "token": w.idp.token("owner")});
    call(connect.clone());
    call(json!({"op": "createVault", "label": "laptop browser"}));
    let kit = call(json!({"op": "exportKit", "passphrase": "kit words", "workFactor": 10}))["text"]
        .as_str()
        .unwrap()
        .to_string();
    call(json!({"op": "verifyKit", "kit": kit, "passphrase": "kit words"}));
    let v = call(json!({"op": "vault"}));
    assert_eq!(v["recovery"], "recovery-ready");
    assert_eq!(v["owner"], true);

    // An upload of two segments, interrupted after the first.
    let docs = call(json!({"op": "newFolder", "name": "Documents"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let big = sample(SEG + 300_000, "BROWSER-PLAINTEXT");
    let u = call(
        json!({"op": "uploadStart", "id": docs, "name": "big.bin", "size": big.len(), "mtimeMs": 1700000000000.0}),
    );
    let id = u["upload"].as_str().unwrap();
    assert_eq!(u["segments"], 2);
    let saved = seal_and_send(id, 0, &big[..SEG]);
    assert!(!contains(&saved, b"big.bin"), "a saved upload is encrypted");
    let state =
        call(json!({"op": "sealState", "passphrase": "unlock", "workFactor": 10}))["state"].clone();
    let mark = try_call(json!({"op": "sealHead"}), &[]).unwrap().1;
    // What waits for an upload is kept without a readable name, and one
    // damaged note does not hide the others.
    let waiting = json!([{"name": "Steuer 2025.pdf", "size": 3}, {"name": "b"}]);
    let mut sealed = call(json!({"op": "sealNotes", "notes": waiting}))["sealed"].clone();
    let first = base64::engine::general_purpose::STANDARD
        .decode(sealed[0].as_str().unwrap())
        .unwrap();
    assert!(!contains(&first, b"Steuer"), "a note is encrypted");
    sealed
        .as_array_mut()
        .unwrap()
        .push(json!("bm90IHNlYWxlZA=="));

    // The page reloads: another thread is another page of this browser.
    let (c2, st2, big2, m2) = (connect.clone(), state.clone(), big.clone(), mark.clone());
    std::thread::spawn(move || {
        call(c2);
        assert!(try_call(
            json!({"op": "openVault", "state": st2, "passphrase": "wrong"}),
            &[]
        )
        .is_err());
        try_call(
            json!({"op": "openVault", "state": st2, "passphrase": "unlock"}),
            &m2,
        )
        .unwrap();
        assert_eq!(
            call(json!({"op": "openNotes", "sealed": sealed}))["notes"],
            json!([waiting[0], waiting[1], null])
        );
        let r = try_call(json!({"op": "uploadResume"}), &saved).unwrap().0;
        assert_eq!(r["confirmed"], json!([true, false]));
        let id = r["upload"].as_str().unwrap().to_string();
        // Another file with this name and size is refused.
        let mut other = big2[..SEG].to_vec();
        other[5] ^= 1;
        let e = try_call(
            json!({"op": "uploadRehash", "upload": id, "index": 0}),
            &other,
        )
        .unwrap_err();
        assert!(e.contains("source changed"), "{e}");
        try_call(
            json!({"op": "uploadRehash", "upload": id, "index": 0}),
            &big2[..SEG],
        )
        .unwrap();
        seal_and_send(&id, 1, &big2[SEG..]);
        call(json!({"op": "uploadFinish", "upload": id}));
    })
    .join()
    .unwrap();
    assert_eq!(call(json!({"op": "refresh"}))["changed"], true);
    let folder = call(json!({"op": "folder", "id": docs}));
    assert_eq!(names(&folder), ["big.bin"]);
    let file = folder["entries"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(read(&file, None), big);
    let facts = call(json!({"op": "facts", "ids": [file]}));
    assert_eq!(facts[&file]["size"], big.len());

    // Collisions: preflight names them, and each choice does what it says.
    let pre = call(
        json!({"op": "preflight", "id": docs, "names": ["big.bin", "BIG.bin", "new.txt", "a/b", ""]}),
    );
    let states: Vec<&str> = pre["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["state"].as_str().unwrap())
        .collect();
    assert_eq!(
        states,
        ["identical", "duplicate", "ok", "invalid", "invalid"]
    );
    assert!(upload(&docs, "big.bin", b"second", "ask")
        .unwrap_err()
        .contains("name collision"));
    upload(&docs, "big.bin", b"second", "newVersion").unwrap();
    upload(&docs, "big.bin", b"third", "keepBoth").unwrap();
    upload(&docs, "BIG.bin", b"fourth", "keepBoth").unwrap();
    upload(&docs, "empty.txt", b"", "ask").unwrap();
    let folder = call(json!({"op": "folder", "id": docs}));
    assert_eq!(
        names(&folder),
        ["BIG.bin", "big (2).bin", "big.bin", "empty.txt"]
    );
    assert_eq!(folder["entries"][0]["similar"], true);
    assert_eq!(read(&file, None), b"second");

    // Versions: the first one restores as current, without new data.
    let versions = call(json!({"op": "versions", "id": file}));
    assert_eq!(versions["versions"].as_array().unwrap().len(), 2);
    assert_eq!(versions["versions"][1]["device"], "laptop browser");
    let first = versions["versions"][1]["version"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(read(&file, Some(&first)), big);
    call(json!({"op": "restoreItemVersion", "id": file, "version": first}));
    assert_eq!(read(&file, None), big);

    // Rename, move, trash, restore and search.
    let e = folder["entries"][3]["id"].as_str().unwrap().to_string();
    call(json!({"op": "renameItem", "id": e, "name": "Leer.txt"}));
    let root = v["root"].as_str().unwrap();
    call(json!({"op": "moveItem", "id": e, "folder": root}));
    assert!(try_call(json!({"op": "moveItem", "id": docs, "folder": docs}), &[]).is_err());
    let hits = call(json!({"op": "search", "query": "leer"}));
    assert_eq!(hits["entries"][0]["path"], "/Leer.txt");
    call(json!({"op": "trashItem", "id": e}));
    let trash = call(json!({"op": "trashList"}));
    assert_eq!(trash["items"][0]["name"], "Leer.txt");
    assert_eq!(trash["items"][0]["daysLeft"], 30);
    call(json!({"op": "untrashItem", "id": e}));
    assert_eq!(
        names(&call(json!({"op": "folder"}))),
        ["Documents", "Leer.txt"]
    );
    call(json!({"op": "trashItem", "id": e}));
    // A change that names no item, or the top folder, is an error.
    let top = call(json!({"op": "folder"}))["id"].clone();
    for op in ["purgeItem", "trashItem", "renameItem"] {
        assert!(try_call(json!({"op": op, "name": "x"}), &[]).is_err());
        assert!(try_call(json!({"op": op, "name": "x", "id": ""}), &[]).is_err());
        assert!(try_call(json!({"op": op, "name": "x", "id": top}), &[]).is_err());
    }
    assert_eq!(names(&call(json!({"op": "folder"}))), ["Documents"]);
    call(json!({"op": "purgeItem", "id": e}));
    assert!(call(json!({"op": "trashList"}))["items"]
        .as_array()
        .unwrap()
        .is_empty());

    // Previews that the page made are checked and shown again.
    upload(root, "photo.png", b"pretend picture", "ask").unwrap();
    let photo = call(json!({"op": "folder"}))["entries"][1]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let roles = [
        ("placeholder", "aa"),
        ("thumbnail", "bbbb"),
        ("preview", "cccccc"),
    ];
    let items: Vec<Value> = roles.iter().map(|(r, p)| json!({"role": r, "length": p.len(), "width": 8, "height": 8, "contentType": "image/webp"})).collect();
    let all: String = roles.iter().map(|r| r.1).collect();
    try_call(
        json!({"op": "publishPreviews", "id": photo, "items": items}),
        all.as_bytes(),
    )
    .unwrap();
    let got = send(
        &call(json!({"op": "sidecarsRequest", "role": "thumbnail", "id": photo})),
        &[],
    );
    let (r, bytes) = try_call(
        json!({"op": "sidecarOpen", "id": photo, "role": "thumbnail"}),
        &got,
    )
    .unwrap();
    assert_eq!(
        (r["state"].as_str(), &bytes[..]),
        (Some("ready"), &b"bbbb"[..])
    );

    // A second browser pairs; the owner types the code that it shows.
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let c3 = connect.clone();
    let other = std::thread::spawn(move || {
        call(c3);
        let p = call(json!({"op": "pair", "label": "phone browser"}));
        tx.send(p["fingerprint"].as_str().unwrap().into()).unwrap();
        assert_eq!(call(json!({"op": "pairStatus"}))["state"], "pending");
        wait.recv().unwrap();
        assert_eq!(call(json!({"op": "pairStatus"}))["state"], "paired");
        let v = call(json!({"op": "vault"}));
        assert_eq!(
            (v["owner"].as_bool(), v["contribute"].as_bool()),
            (Some(false), Some(true))
        );
        assert_eq!(
            names(&call(json!({"op": "folder"}))),
            ["Documents", "photo.png"]
        );
        let own = call(json!({"op": "devices"}));
        assert_eq!(own["devices"].as_array().unwrap().len(), 1);
        assert_eq!(own["devices"][0]["capabilities"], "read,contribute,derive");
        // It never purges or approves.
        let id = call(json!({"op": "folder"}))["entries"][1]["id"].clone();
        assert!(try_call(json!({"op": "purgeItem", "id": id}), &[]).is_err());
        wait.recv().unwrap();
        assert!(
            try_call(json!({"op": "refresh"}), &[]).is_err(),
            "a revoked browser reads on"
        );
    });
    let code = rx.recv().unwrap();
    let asks = call(json!({"op": "pairings"}));
    let request = asks["pairings"][0]["request"].clone();
    let wrong = json!({"op": "approvePairing", "request": request, "code": "ZZZZZ ZZZZZ ZZZZZ ZZZZZ", "label": "phone browser"});
    assert!(try_call(wrong, &[]).is_err());
    call(
        json!({"op": "approvePairing", "request": request, "code": code, "label": "phone browser"}),
    );
    go.send(()).unwrap();
    let devices = loop {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let d = call(json!({"op": "devices"}));
        if d["devices"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| !x["lastSeen"].is_null())
        {
            break d;
        }
    };
    let phone = devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["label"] == "phone browser")
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    call(json!({"op": "refresh"}));
    // A manifest that waits for an answer, and a note, are from before the
    // removal and its new keys.
    let u = json!({"op": "uploadStart", "id": docs, "name": "big.bin", "size": 5, "mtimeMs": 0});
    let held = call(u)["upload"].as_str().unwrap().to_string();
    seal_and_send(&held, 0, b"later");
    let e = try_call(json!({"op": "uploadFinish", "upload": held}), &[]).unwrap_err();
    assert!(e.contains("name collision"), "{e}");
    let note = json!([{"name": "waiting.txt"}]);
    let sealed = call(json!({"op": "sealNotes", "notes": note}))["sealed"].clone();
    call(json!({"op": "prepareKeys"}));
    let kept = try_call(json!({"op": "sealHead"}), &[]).unwrap().1;
    call(json!({"op": "revokeDevice", "device": phone["device"]}));
    go.send(()).unwrap();
    assert_eq!(
        call(json!({"op": "openNotes", "sealed": sealed}))["notes"],
        note
    );
    let done = call(json!({"op": "uploadFinish", "upload": held, "collision": "keepBoth"}));
    assert_eq!(read(done["id"].as_str().unwrap(), None), b"later");
    let wrapped =
        "SELECT access_epoch FROM manifests WHERE visible ORDER BY access_epoch DESC LIMIT 1";
    assert_eq!(query(&w, wrapped), "2");
    // The page that stopped during the removal has the new keys from what it
    // kept, without the envelopes of the service.
    w.sql("CREATE TABLE aside AS SELECT * FROM device_envelopes");
    w.sql("DELETE FROM device_envelopes");
    let (c2, st2) = (connect.clone(), state.clone());
    std::thread::spawn(move || {
        call(c2);
        let open = json!({"op": "openVault", "state": st2, "passphrase": "unlock"});
        try_call(open, &kept).unwrap();
        assert_eq!(call(json!({"op": "vault"}))["owner"], true);
    })
    .join()
    .unwrap();
    w.sql("INSERT INTO device_envelopes SELECT * FROM aside");
    other.join().unwrap();

    // Storage holds no name and no plaintext, and the kit alone restores.
    let stored = every_stored_byte(&w.target);
    for marker in [
        &b"BROWSER-PLAINTEXT"[..],
        b"big.bin",
        b"Documents",
        b"photo.png",
        b"laptop browser",
    ] {
        assert!(!contains(&stored, marker));
    }
    let kit_path = w.dir.path().join("browser.kit");
    std::fs::write(&kit_path, kit).unwrap();
    let pass = w.dir.path().join("kit.pass");
    std::fs::write(&pass, "kit words\n").unwrap();
    let out = w.dir.path().join("restored");
    let r = std::process::Command::new(reader())
        .args(["restore", "--key-file"])
        .arg(&kit_path)
        .arg("--passphrase-file")
        .arg(&pass)
        .arg("--source")
        .arg(&w.target)
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stdout));
    assert_eq!(std::fs::read(out.join("Documents/big.bin")).unwrap(), big);

    // A page whose state is older than its head mark accepts no rollback;
    // here the mark of the current head opens fine.
    let mark = try_call(json!({"op": "sealHead"}), &[]).unwrap().1;
    call(json!({"op": "openVault", "state": state, "passphrase": "unlock"}));
    try_call(
        json!({"op": "openVault", "state": state, "passphrase": "unlock"}),
        &mark,
    )
    .unwrap();
}

/// Another page: the calls of one thread, one at a time.
struct Page(std::sync::mpsc::Sender<Ask>, std::thread::JoinHandle<()>);
type Answer = Result<(Value, Vec<u8>), String>;
type Ask = (Value, Vec<u8>, std::sync::mpsc::Sender<Answer>);

impl Page {
    fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Ask>();
        let run = std::thread::spawn(move || {
            for (req, input, back) in rx {
                back.send(try_call(req, &input)).unwrap();
            }
        });
        Self(tx, run)
    }
    fn ask(&self, req: Value, input: &[u8]) -> Answer {
        let (tx, rx) = std::sync::mpsc::channel();
        self.0.send((req, input.to_vec(), tx)).unwrap();
        rx.recv().unwrap()
    }
    fn call(&self, req: Value) -> Value {
        self.ask(req.clone(), &[])
            .unwrap_or_else(|e| panic!("{req}: {e}"))
            .0
    }
    fn close(self) {
        drop(self.0);
        self.1.join().unwrap();
    }
}

#[test]
fn what_another_device_did_meanwhile_never_loses_a_file() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let connect = json!({"op": "connect", "base": w.service.url, "token": w.idp.token("owner")});
    call(connect.clone());
    call(json!({"op": "createVault", "label": "one"}));
    let root = call(json!({"op": "vault"}))["root"].clone();
    let folder = |name: &str| call(json!({"op": "newFolder", "name": name}))["id"].clone();
    let (purged, trashed, kept) = (folder("purged"), folder("trashed"), folder("kept"));
    let file = upload(root.as_str().unwrap(), "a.txt", b"restored", "ask").unwrap()["id"].clone();
    call(json!({"op": "trashItem", "id": file}));
    let state =
        call(json!({"op": "sealState", "passphrase": "unlock", "workFactor": 10}))["state"].clone();
    let other = Page::new();
    other.call(connect);
    other.call(json!({"op": "openVault", "state": state, "passphrase": "unlock"}));

    // A restores, and B still shows the old trash.
    other.call(json!({"op": "untrashItem", "id": file}));
    let e = try_call(json!({"op": "purgeItem", "id": file}), &[]).unwrap_err();
    assert!(e.contains("restored"), "{e}");
    assert_eq!(read(file.as_str().unwrap(), None), b"restored");

    // The folder of an upload is purged, or goes to the trash, before the
    // upload ends.
    for (dest, gone) in [(&purged, true), (&trashed, false)] {
        call(json!({"op": "refresh"}));
        let u = call(
            json!({"op": "uploadStart", "id": dest, "name": "late.txt", "size": 4, "mtimeMs": 0}),
        );
        let id = u["upload"].as_str().unwrap().to_string();
        seal_and_send(&id, 0, b"late");
        other.call(json!({"op": "refresh"}));
        other.call(json!({"op": "trashItem", "id": dest}));
        if gone {
            other.call(json!({"op": "purgeItem", "id": dest}));
        }
        let head = other.call(json!({"op": "vault"}))["head"].clone();
        for _ in 0..2 {
            let e = try_call(json!({"op": "uploadFinish", "upload": id}), &[]).unwrap_err();
            assert!(e.starts_with("missing destination"), "{e}");
        }
        assert_eq!(call(json!({"op": "refresh"}))["head"], head);
        // Another folder takes it, and nothing is sent again.
        let done = call(
            json!({"op": "uploadFinish", "upload": id, "folder": kept, "collision": "keepBoth"}),
        );
        assert_eq!(read(done["id"].as_str().unwrap(), None), b"late");
        let into = json!({"op": "uploadStart", "id": dest, "name": "x", "size": 1, "mtimeMs": 0});
        assert!(try_call(into, &[]).is_err());
    }
    assert_eq!(
        names(&call(json!({"op": "folder", "id": kept}))),
        ["late (2).txt", "late.txt"]
    );
    other.close();
}

#[test]
fn a_second_owner_page_takes_over_and_replaces_the_recovery_key() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let connect = json!({"op": "connect", "base": w.service.url, "token": w.idp.token("owner")});
    call(connect.clone());
    call(json!({"op": "createVault", "label": "one"}));
    let first = call(json!({"op": "vault"}));
    assert_eq!(first["ownerDevices"], 1);
    let root = first["root"].as_str().unwrap().to_string();
    upload(&root, "a.txt", b"first", "ask").unwrap();

    let b = Page::new();
    b.call(connect.clone());
    let asked = b.call(json!({"op": "pair", "label": "two", "owner": true}));
    call(
        json!({"op": "approvePairing", "request": asked["request"], "label": "two",
                "code": asked["fingerprint"], "owner": true}),
    );
    assert_eq!(b.call(json!({"op": "pairStatus"}))["state"], "paired");
    let state = b.call(json!({"op": "sealState", "passphrase": "unlock", "workFactor": 10}))
        ["state"]
        .clone();
    assert_eq!(b.call(json!({"op": "vault"}))["ownerDevices"], 2);

    // The second page removes the first. What it learned since its state
    // was sealed is in the head mark, without the passphrase.
    let me = call(json!({"op": "status"}))["deviceId"].clone();
    b.call(json!({"op": "revokeDevice", "device": me}));
    let mark = |p: &Page| p.ask(json!({"op": "sealHead"}), &[]).unwrap().1;
    let first_mark = mark(&b);
    b.close();
    let open = |state: &Value, mark: &[u8]| {
        let p = Page::new();
        p.call(connect.clone());
        let req = json!({"op": "openVault", "state": state, "passphrase": "unlock"});
        p.ask(req, mark).unwrap();
        p
    };
    let c = open(&state, &first_mark);
    let mut other = first_mark.clone();
    *other.last_mut().unwrap() ^= 1;
    let p = Page::new();
    p.call(connect.clone());
    let req = json!({"op": "openVault", "state": state, "passphrase": "unlock"});
    assert!(p.ask(req, &other).is_err());
    assert!(try_call(json!({"op": "refresh"}), &[]).is_err());

    // The passphrase of the stored state, before it is replaced.
    let check = |pass: &str| {
        c.ask(
            json!({"op": "checkPassphrase", "state": state, "passphrase": pass}),
            &[],
        )
    };
    assert!(check("wrong").is_err());
    check("unlock").unwrap();

    // A new recovery key, with a page that closes half-way.
    assert_eq!(c.call(json!({"op": "recoveryKey"}))["step"], "none");
    let kit = c.call(json!({"op": "beginRecoveryKey", "locations": []}))["text"].clone();
    assert!(c.ask(json!({"op": "continueRecoveryKey"}), &[]).is_err());
    c.call(json!({"op": "testRecoveryKey", "kit": kit}));
    let r = c.call(json!({"op": "continueRecoveryKey", "limit": 1}));
    assert!(r["outstanding"].as_u64().unwrap() > 0, "{r}");
    let later = mark(&c);
    c.close();
    let d = open(&state, &later);
    assert_eq!(d.call(json!({"op": "recoveryKey"}))["step"], "cover");
    while d.call(json!({"op": "continueRecoveryKey"}))["outstanding"] != 0 {}
    d.call(json!({"op": "finishRecoveryKey"}));
    let r = d.call(json!({"op": "recoveryKey"}));
    assert_eq!((&r["step"], &r["outstanding"]), (&"none".into(), &0.into()));
    assert_eq!(d.call(json!({"op": "vault"}))["recovery"], "recovery-ready");
    let shown = d.call(json!({"op": "folder", "id": root}));
    assert_eq!(names(&shown), ["a.txt"]);
    assert_eq!(d.call(json!({"op": "history"}))["kind"], "none");
    let saved = match Kit::parse(kit.as_str().unwrap()).unwrap() {
        KitFile::Open(k) => k,
        KitFile::Protected(_) => panic!("protected"),
    };
    assert_eq!(restore_from_root(&w, &saved, "a.txt"), b"first");
}
