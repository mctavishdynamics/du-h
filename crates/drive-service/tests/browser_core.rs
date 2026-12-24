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

/// The kind of the error that a request ends with.
fn kind_of(req: Value) -> String {
    let (text, _) = drive_web::call_with(&req.to_string(), &[], clock);
    let v: Value = serde_json::from_str(&text).unwrap();
    v["error"]["kind"].as_str().unwrap_or_default().to_string()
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
    assert_eq!(v["recoveryRead"], "service");
    let weaker = "The kit opens this vault. Storage was not read independently yet.";
    assert_eq!(v["recoveryNote"], weaker);
    assert_eq!(v["owner"], true);

    // An upload of two segments, interrupted after the first.
    let docs = call(json!({"op": "newFolder", "name": "Documents"}))["id"]
        .as_str()
        .unwrap()
        .to_string();
    // The storage that the folder names goes along with its uploads.
    call(json!({"op": "placeFolder", "id": docs, "targets": ["second", "local-1"]}));
    let place = call(json!({"op": "folderPlacement", "id": docs}));
    assert_eq!(place["targets"], json!(["second", "local-1"]), "{place}");
    assert_eq!(place["mayChange"], true);
    let top = json!({"op": "placeFolder", "targets": ["second"]});
    assert!(try_call(top, &[]).unwrap_err().contains("top folder"));
    let big = sample(SEG + 300_000, "BROWSER-PLAINTEXT");
    let u = call(
        json!({"op": "uploadStart", "id": docs, "name": "big.bin", "size": big.len(), "mtimeMs": 1700000000000.0}),
    );
    let id = u["upload"].as_str().unwrap();
    assert_eq!(u["segments"], 2);
    let wanted = "SELECT array_to_string(wanted, ' ') FROM upload_sessions \
        WHERE array_length(wanted, 1) > 0";
    assert_eq!(query(&w, wanted), "second local-1");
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
        json!({"op": "preflight", "id": docs, "names": ["big.bin", "BIG.bin", "new.txt", "New.txt", "new.txt", "a/b", ""]}),
    );
    let states: Vec<&str> = pre["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["state"].as_str().unwrap())
        .collect();
    assert_eq!(
        states,
        [
            "identical",
            "similar",
            "ok",
            "ok",
            "duplicate",
            "invalid",
            "invalid"
        ]
    );
    assert_eq!(pre["names"][2]["alike"], json!(["New.txt"]));
    assert_eq!(
        pre["names"][0]["existing"]["version"],
        folder["entries"][0]["version"]
    );
    // From two source folders, the same two are a duplicate.
    let pre = call(
        json!({"op": "preflight", "id": docs, "names": ["new.txt", "New.txt"], "sources": ["a", "b"]}),
    );
    assert_eq!(pre["names"][1]["state"], "duplicate");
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
        let paired = call(json!({"op": "pairStatus"}));
        assert_eq!(paired["state"], "paired");
        assert_eq!(paired["firstSight"], drive_client::pairing::FIRST_SIGHT);
        assert!(paired["head"].as_u64().unwrap() > 1, "{paired}");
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
        let state = call(json!({"op": "sealState", "passphrase": "unlock", "workFactor": 10}))
            ["state"]
            .clone();
        // It never purges or approves.
        let id = call(json!({"op": "folder"}))["entries"][1]["id"].clone();
        assert!(try_call(json!({"op": "purgeItem", "id": id}), &[]).is_err());
        wait.recv().unwrap();
        // It learns from the signed history that it was removed, here and
        // when it opens what it kept.
        assert_eq!(kind_of(json!({"op": "refresh"})), "removed");
        let again = json!({"op": "openVault", "state": state, "passphrase": "unlock"});
        assert_eq!(kind_of(again), "removed");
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
    let devices = until_ok("the phone was seen", || {
        let d = call(json!({"op": "devices"}));
        let list = d["devices"].as_array().unwrap();
        if list.iter().all(|x| !x["lastSeen"].is_null()) {
            Ok(d)
        } else {
            Err(d)
        }
    });
    let phone = devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["label"] == "phone browser")
        .unwrap();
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
    other.call(connect.clone());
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

    // The manifests of a group are stored when a removal changes the keys.
    let third = Page::new();
    third.call(connect.clone());
    let asked = third.call(json!({"op": "pair", "label": "three"}));
    call(
        json!({"op": "approvePairing", "request": asked["request"], "label": "three",
                "code": asked["fingerprint"]}),
    );
    assert_eq!(third.call(json!({"op": "pairStatus"}))["state"], "paired");
    let lost = third.call(json!({"op": "status"}))["deviceId"].clone();
    third.close();
    call(json!({"op": "refresh"}));
    let kept = kept.as_str().unwrap();
    let group: Vec<Value> = (0..3)
        .map(|i| json!({"upload": sent(kept, &format!("g{i}"), format!("group {i}").as_bytes())}))
        .collect();
    for u in &group {
        call(json!({"op": "uploadManifest", "upload": u["upload"]}));
    }
    other.call(json!({"op": "refresh"}));
    other.call(json!({"op": "revokeDevice", "device": lost}));
    let at = other.call(json!({"op": "vault"}))["head"].as_u64().unwrap();
    let done = call(json!({"op": "uploadFinishMany", "uploads": group}))["uploads"].clone();
    for (i, d) in done.as_array().unwrap().iter().enumerate() {
        let id = d["ok"]["id"].as_str().unwrap_or_else(|| panic!("{d}"));
        assert_eq!(read(id, None), format!("group {i}").as_bytes());
    }
    assert_eq!(head(), at + 1, "one revision for all of them");
    let new = common::query(
        &w,
        "SELECT count(*) FROM manifests WHERE visible AND access_epoch = 2",
    );
    assert_eq!(new, "3", "all of them have the keys of today");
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
    // The saved kit is tested again later, as any other.
    d.call(json!({"op": "verifyKit", "kit": kit}));
    let saved = match Kit::parse(kit.as_str().unwrap()).unwrap() {
        KitFile::Open(k) => k,
        KitFile::Protected(_) => panic!("protected"),
    };
    assert_eq!(restore_from_root(&w, &saved, "a.txt"), b"first");
}

fn ids(folder: &Value) -> Vec<String> {
    let id = |e: &Value| e["id"].as_str().unwrap().to_string();
    folder["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(id)
        .collect()
}

fn head() -> u64 {
    call(json!({"op": "vault"}))["head"].as_u64().unwrap()
}

/// Every segment sent, and no revision yet.
fn sent(folder: &str, name: &str, data: &[u8]) -> String {
    let u = call(
        json!({"op": "uploadStart", "id": folder, "name": name, "size": data.len(), "mtimeMs": 1700000000000.0}),
    );
    let id = u["upload"].as_str().unwrap().to_string();
    for (i, chunk) in data.chunks(SEG).enumerate() {
        seal_and_send(&id, i, chunk);
    }
    id
}

/// 31 days ahead: what is in the trash now is past its time.
fn later() -> u64 {
    clock() + 31 * 86400
}

fn object_count(root: &std::path::Path) -> usize {
    let mut stack = vec![root.join(drive_archive::layout::OBJECTS_PREFIX)];
    let mut n = 0;
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn many_changes_are_one_revision_and_a_cleanup_frees_the_storage() {
    let second = tempfile::tempdir().unwrap();
    let Some(w) = World::configured(
        &format!(
            "[[targets]]\nkind = \"server-local\"\nid = \"replica\"\nroot = \"{}\"\nreplica = true\n",
            second.path().display()
        ),
        // The page of the last part has a clock that is a month ahead.
        "deletion_grace_seconds = 2\nsignature_skew_seconds = 4000000\n",
    ) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    call(json!({"op": "connect", "base": w.service.url, "token": w.idp.token("owner")}));
    call(json!({"op": "createVault", "label": "browser"}));
    let root = call(json!({"op": "vault"}))["root"]
        .as_str()
        .unwrap()
        .to_string();

    // The folders of a drop: 100 of them, one of which exists, two that
    // cannot be, in one revision; the same drop again adds none.
    call(json!({"op": "newFolder", "id": root, "name": "Tree"}));
    upload(&root, "taken", b"a file", "ask").unwrap();
    let mut paths = vec![
        json!(["taken", "inside"]),
        json!(["Tree"]),
        json!(["bad/name"]),
    ];
    paths.extend((0..100).map(|i| json!(["Tree", format!("f{}", i / 10), format!("g{i}")])));
    let before = head();
    let made = call(json!({"op": "newFolders", "id": root, "paths": paths}))["folders"].clone();
    assert_eq!(head(), before + 1);
    assert_eq!(made[0]["reason"], "taken is in the way");
    assert!(made[2]["reason"].is_string());
    assert_eq!(
        names(&call(json!({"op": "folder", "id": made[1]["id"]}))).len(),
        10
    );
    let again = call(json!({"op": "newFolders", "id": root, "paths": paths}))["folders"].clone();
    assert_eq!((head(), &again[50]), (before + 1, &made[50]));

    // Several finished uploads are one revision; a taken name takes only its
    // own file out, and that one can still go in under another name.
    let tree = made[1]["id"].as_str().unwrap().to_string();
    upload(&tree, "old.txt", b"the old one", "ask").unwrap();
    let mut group: Vec<Value> = (0..8)
        .map(|i| json!({"upload": sent(&tree, &format!("n{i}.txt"), format!("text {i}").as_bytes())}))
        .collect();
    let clash = sent(&tree, "old.txt", b"the new one");
    group.push(json!({"upload": clash}));
    group.push(json!({"upload": sent(&tree, "n0.txt", b"twice"), "collision": "keepBoth"}));
    let before = head();
    let done = call(json!({"op": "uploadFinishMany", "uploads": group}))["uploads"].clone();
    assert_eq!(head(), before + 1);
    assert!(done[8]["error"]
        .as_str()
        .unwrap()
        .contains("name collision"));
    assert_eq!(read(done[3]["ok"]["id"].as_str().unwrap(), None), b"text 3");
    assert_eq!(read(done[9]["ok"]["id"].as_str().unwrap(), None), b"twice");
    call(json!({"op": "uploadFinish", "upload": clash, "collision": "keepBoth"}));
    let have = names(&call(json!({"op": "folder", "id": tree})));
    assert!(
        have.contains(&"n0 (2).txt".into()) && have.contains(&"old (2).txt".into()),
        "{have:?}"
    );

    // A move keeps both where a name is taken, in one revision.
    let to = again[60]["id"].as_str().unwrap().to_string();
    upload(&to, "n1.txt", b"was here", "ask").unwrap();
    let moving = json!([done[1]["ok"]["id"], done[2]["ok"]["id"]]);
    assert!(try_call(json!({"op": "moveItem", "ids": moving, "folder": to}), &[]).is_err());
    let before = head();
    call(json!({"op": "moveItem", "ids": moving, "folder": to, "keepBoth": [done[1]["ok"]["id"]]}));
    assert_eq!(head(), before + 1);
    let mut have = names(&call(json!({"op": "folder", "id": to})));
    have.sort();
    assert_eq!(have, ["n1 (2).txt", "n1.txt", "n2.txt"]);

    // Recent files: the newest first, with where and from which device.
    let recent = call(json!({"op": "recent"}))["entries"].clone();
    assert_eq!(recent[0]["name"], "n1.txt");
    assert_eq!(recent[0]["device"], "browser");
    assert!(
        recent[0]["path"].as_str().unwrap().starts_with("/Tree/f"),
        "{}",
        recent[0]
    );

    // A trashed item whose name was used again comes back with a number, in
    // one revision; without the word it is refused.
    let old = done[3]["ok"]["id"].clone();
    call(json!({"op": "trashItem", "id": old}));
    call(json!({"op": "renameItem", "id": done[1]["ok"]["id"], "name": "n3.txt"}));
    call(json!({"op": "moveItem", "id": done[1]["ok"]["id"], "folder": tree}));
    assert!(try_call(json!({"op": "untrashItem", "ids": [old]}), &[]).is_err());
    let before = head();
    call(json!({"op": "untrashItem", "ids": [old], "keepBoth": true}));
    assert_eq!(head(), before + 1);
    let there = names(&call(json!({"op": "folder", "id": tree})));
    assert!(
        there.contains(&"n3 (2).txt".into()) && there.contains(&"n3.txt".into()),
        "{there:?}"
    );
    call(json!({"op": "renameItem", "id": done[1]["ok"]["id"], "name": "n1 (2).txt"}));
    call(json!({"op": "moveItem", "id": done[1]["ok"]["id"], "folder": to}));
    call(json!({"op": "renameItem", "id": old, "name": "n3.txt"}));

    // What an archive holds: folders first, and an empty one, too.
    let plan = call(json!({"op": "treePlan", "ids": [to, tree]}))["entries"].clone();
    let all: Vec<&str> = plan
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert_eq!(all[..2], ["Tree", "Tree/f0"]);
    assert!(all.contains(&"Tree/f0/g3"), "{all:?}");
    assert!(all.iter().any(|p| p.ends_with("/n1 (2).txt")));
    let file = plan
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["path"] == "Tree/n3.txt")
        .unwrap();
    assert_eq!((&file["size"], &file["segments"]), (&json!(6), &json!([6])));

    // More matches than an interface shows at once are counted.
    let many: Vec<Value> = (0..1200)
        .map(|i| json!(["Many", format!("match {i}")]))
        .collect();
    let many = call(json!({"op": "newFolders", "id": root, "paths": many}));
    let r = call(json!({"op": "search", "query": "match"}));
    assert_eq!(
        (r["entries"].as_array().unwrap().len(), &r["total"]),
        (1000, &json!(1200))
    );
    let r = call(json!({"op": "search", "query": "match", "under": tree}));
    assert_eq!(r["total"], 0);
    let all: Vec<Value> = many["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].clone())
        .collect();
    call(json!({"op": "trashItem", "ids": all}));
    call(json!({"op": "purgeItem", "ids": all}));
    let top = names(&call(json!({"op": "folder"})));
    let at = top.iter().position(|n| n == "Many").unwrap();
    let id = ids(&call(json!({"op": "folder"})))[at].clone();
    call(json!({"op": "trashItem", "id": id}));
    call(json!({"op": "purgeItem", "id": id}));

    // One old version of three goes, the others stay.
    let v = upload(&root, "video.bin", &vec![1; 70_000], "ask").unwrap();
    let video = v["id"].as_str().unwrap().to_string();
    upload(&root, "video.bin", &vec![2; 80_000], "newVersion").unwrap();
    let last = upload(&root, "video.bin", &vec![3; 90_000], "newVersion").unwrap();
    let current = json!({"op": "purgeItem", "id": video, "version": last["version"]});
    assert!(
        try_call(current, &[]).is_err(),
        "the current version is purged"
    );
    call(json!({"op": "purgeItem", "id": video, "version": v["version"]}));
    let o = call(json!({"op": "cleanupOutlook"}));
    assert_eq!(
        (o["objects"].as_u64(), o["expired"].as_u64()),
        (Some(1), Some(0))
    );
    assert_eq!(read(&video, None), vec![3; 90_000]);
    let versions = call(json!({"op": "versions", "id": video}))["versions"].clone();
    assert_eq!(versions[2]["purged"], true);
    assert_eq!(
        read(&video, versions[1]["version"].as_str()),
        vec![2; 80_000]
    );

    // The whole trash goes in one revision: a folder, and a file that was
    // deleted out of it before.
    call(json!({"op": "trashItem", "id": done[4]["ok"]["id"]}));
    call(json!({"op": "trashItem", "ids": [tree, video]}));
    let trash = call(json!({"op": "trashList"}));
    let list = trash["items"].as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert!(trash["size"].as_u64().unwrap() > 170_000);
    let of = |id: &str| {
        list.iter().find(|t| t["id"] == id).unwrap()["size"]
            .as_u64()
            .unwrap()
    };
    assert!(of(&tree) + of(&video) == trash["size"].as_u64().unwrap());
    let all: Vec<Value> = list.iter().map(|t| t["id"].clone()).collect();
    let before = head();
    call(json!({"op": "purgeItem", "ids": all}));
    assert_eq!(head(), before + 1);
    assert_eq!(names(&call(json!({"op": "folder"}))), ["taken"]);
    assert_eq!(call(json!({"op": "trashList"}))["items"], json!([]));

    // The cleanup: the plan names everything once, and after the waiting
    // period the objects are gone from both places.
    let o = call(json!({"op": "cleanupOutlook"}));
    let done = call(json!({"op": "planCleanup"}));
    assert_eq!(o["objects"], done["objects"]);
    assert_eq!(done["plans"].as_array().unwrap().len(), 1);
    let o = call(json!({"op": "cleanupOutlook"}));
    assert_eq!(o["objects"], 0, "a planned object is planned again");
    until("the plan is done", || {
        call(json!({"op": "plans"}))["plans"][0]["state"] == "done"
    });
    assert_eq!(
        (object_count(&w.target), object_count(second.path())),
        (1, 1)
    );
    assert_eq!(call(json!({"op": "cleanupOutlook"}))["objects"], 0);

    // A plan that the owner canceled does not come back by itself.
    let v = upload(&root, "again.bin", &vec![4; 70_000], "ask").unwrap();
    call(json!({"op": "trashItem", "id": v["id"]}));
    call(json!({"op": "purgeItem", "id": v["id"]}));
    let plan = call(json!({"op": "planCleanup"}))["plans"][0]["planId"].clone();
    call(json!({"op": "cancelPlan", "plan": plan}));
    let daily = json!({"op": "cleanupOutlook", "daily": true});
    assert_eq!(call(daily)["objects"], 0);
    assert_eq!(call(json!({"op": "cleanupOutlook"}))["objects"], 1);

    // A month later what is in the trash goes by itself with the cleanup.
    let id = ids(&call(json!({"op": "folder"})))[0].clone();
    call(json!({"op": "trashItem", "id": id}));
    let state = call(json!({"op": "sealState", "passphrase": "unlock"}))["state"].clone();
    let at = |req: Value| -> Value {
        let (t, _) = drive_web::call_with(&req.to_string(), &[], later);
        serde_json::from_str::<Value>(&t).unwrap()
    };
    let r = at(json!({"op": "openVault", "state": state, "passphrase": "unlock"}));
    assert!(r["error"].is_null(), "{r}");
    // This page never saw it in the trash on an earlier day, so only the
    // owner cleans it up now.
    let r = at(json!({"op": "cleanupOutlook", "daily": true}));
    assert_eq!(r["ok"]["expired"], 0, "{r}");
    let r = at(json!({"op": "cleanupOutlook"}));
    assert_eq!(
        (&r["ok"]["expired"], &r["ok"]["objects"]),
        (&json!(1), &json!(2)),
        "{r}"
    );
    let r = at(json!({"op": "planCleanup"}));
    assert_eq!(r["ok"]["expired"], 1, "{r}");
}

/// What the owner saw before an upload began holds when it ends.
#[test]
fn an_upload_goes_only_where_the_owner_agreed() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    call(json!({"op": "connect", "base": w.service.url, "token": w.idp.token("owner")}));
    call(json!({"op": "createVault", "label": "one"}));
    let root = call(json!({"op": "vault"}))["root"]
        .as_str()
        .unwrap()
        .to_string();

    // Names of one source folder that only look alike come together, each
    // as it is; without the word of the preflight they collide.
    let pre = call(json!({"op": "preflight", "id": root, "names": ["Plan.txt", "plan.txt"]}));
    let group: Vec<Value> = pre["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| {
            assert_eq!(n["state"], "ok");
            let name = n["name"].as_str().unwrap();
            json!({"upload": sent(&root, name, name.as_bytes()), "alike": n["alike"]})
        })
        .collect();
    let done = call(json!({"op": "uploadFinishMany", "uploads": group}))["uploads"].clone();
    for (d, text) in done
        .as_array()
        .unwrap()
        .iter()
        .zip(["Plan.txt", "plan.txt"])
    {
        assert_eq!(read(d["ok"]["id"].as_str().unwrap(), None), text.as_bytes());
    }
    assert!(upload(&root, "PLAN.txt", b"another plan", "ask")
        .unwrap_err()
        .contains("name collision"));
    // So do folders, and again when they are there already.
    let paths = json!([["Src"], ["src"], ["src", "In"], ["src", "in"]]);
    let made = call(json!({"op": "newFolders", "id": root, "paths": paths}))["folders"].clone();
    assert!(
        made.as_array().unwrap().iter().all(|f| f["id"].is_string()),
        "{made}"
    );
    assert_ne!(made[0], made[1]);
    let again = call(json!({"op": "newFolders", "id": root, "paths": paths}))["folders"].clone();
    assert_eq!(again, made);
    let other = call(json!({"op": "newFolders", "id": root, "paths": [["SRC"]]}));
    assert!(
        other["folders"][0]["reason"].is_string(),
        "a folder of another source"
    );

    // A new version goes on the version that the owner saw, and on no other.
    let file = done[0]["ok"]["id"].as_str().unwrap().to_string();
    let saw = done[0]["ok"]["version"].clone();
    upload(&root, "Plan.txt", b"made meanwhile", "newVersion").unwrap();
    let late = sent(&root, "Plan.txt", b"late");
    let finish = |expects: &Value| {
        try_call(
            json!({"op": "uploadFinish", "upload": late, "collision": "newVersion", "expects": expects}),
            &[],
        )
    };
    let e = finish(&saw).unwrap_err();
    assert!(e.starts_with("name collision"), "{e}");
    assert_eq!(read(&file, None), b"made meanwhile");
    // Asked again, the owner agrees to what is there now.
    let now = call(json!({"op": "preflight", "id": root, "names": ["Plan.txt"]}));
    finish(&now["names"][0]["existing"]["version"]).unwrap();
    assert_eq!(read(&file, None), b"late");
}

#[test]
fn a_restore_never_picks_a_folder_by_itself_and_a_purge_takes_the_previews() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    call(json!({"op": "connect", "base": w.service.url, "token": w.idp.token("owner")}));
    call(json!({"op": "createVault", "label": "one"}));
    let root = call(json!({"op": "vault"}))["root"]
        .as_str()
        .unwrap()
        .to_string();
    let folder = |at: &str, name: &str| {
        let made = call(json!({"op": "newFolder", "id": at, "name": name}));
        made["id"].as_str().unwrap().to_string()
    };
    let (gone, kept, to) = (
        folder(&root, "Gone"),
        folder(&root, "Kept"),
        folder(&root, "To"),
    );
    let deep = folder(&gone, "Deep");
    let file = |at: &str, name: &str| {
        let done = upload(at, name, name.as_bytes(), "ask").unwrap();
        done["id"].as_str().unwrap().to_string()
    };
    let (a, b, c) = (
        file(&deep, "a.txt"),
        file(&kept, "b.txt"),
        file(&deep, "c.txt"),
    );
    for id in [&a, &b, &c, &gone] {
        call(json!({"op": "trashItem", "id": id}));
    }
    // The folder is gone: an error of its own, and nothing moved.
    let before = head();
    let e = try_call(json!({"op": "untrashItem", "ids": [a, b]}), &[]).unwrap_err();
    assert!(e.starts_with("folder gone: "), "{e}");
    assert_eq!(head(), before);
    // Only what lost its folder goes into the chosen one.
    call(json!({"op": "untrashItem", "ids": [a, b], "folder": to, "onlyGone": true}));
    assert_eq!(head(), before + 1);
    let inside = |id: &str| names(&call(json!({"op": "folder", "id": id})));
    assert_eq!(
        (inside(&to), inside(&kept)),
        (vec!["a.txt".into()], vec!["b.txt".into()])
    );
    // A folder that comes back in the same change is not gone, however deep.
    call(json!({"op": "untrashItem", "ids": [c, gone]}));
    assert_eq!(inside(&deep), ["c.txt"]);
    // A chosen folder takes it also when its own is there.
    call(json!({"op": "trashItem", "id": c}));
    call(json!({"op": "untrashItem", "id": c, "folder": to}));
    assert_eq!(inside(&to), ["a.txt", "c.txt"]);
    call(json!({"op": "trashItem", "id": b}));
    call(json!({"op": "trashItem", "id": to}));
    assert!(try_call(json!({"op": "untrashItem", "id": b, "folder": to}), &[]).is_err());

    // The previews of a purged file go with it, and a service that cannot
    // drop them does not stop the purge.
    let previews = || query(&w, "SELECT count(*) FROM sidecars");
    let pictures = ["one.png", "two.png"].map(|name| {
        let id = file(&root, name);
        let items = ["placeholder", "thumbnail", "preview"].map(|r| {
            json!({"role": r, "length": 1, "width": 8, "height": 8, "contentType": "image/webp"})
        });
        try_call(
            json!({"op": "publishPreviews", "id": id, "items": items}),
            b"abc",
        )
        .unwrap();
        call(json!({"op": "trashItem", "id": id}));
        id
    });
    assert_eq!(previews(), "6");
    call(json!({"op": "purgeItem", "id": pictures[0]}));
    assert_eq!(previews(), "3");
    w.sql("ALTER TABLE sidecars RENAME TO aside");
    call(json!({"op": "purgeItem", "id": pictures[1]}));
    w.sql("ALTER TABLE aside RENAME TO sidecars");
    assert_eq!(previews(), "3");
}

/// What a browser keeps for itself opens after the keys of the vault
/// changed, and so does what an earlier version sealed for the vault.
#[test]
fn what_a_browser_keeps_is_for_itself_alone() {
    use drive_archive::crypto;
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let connect = json!({"op": "connect", "base": w.service.url, "token": w.idp.token("owner")});
    call(connect.clone());
    call(json!({"op": "createVault", "label": "one"}));
    let root = call(json!({"op": "vault"}))["root"].clone();
    let sealed = call(json!({"op": "sealState", "passphrase": "unlock", "workFactor": 10}));
    let state = base64::engine::general_purpose::STANDARD
        .decode(sealed["state"].as_str().unwrap())
        .unwrap();
    let keys = drive_client::state::DeviceState::unseal(&state, "unlock".to_string().into())
        .unwrap()
        .keys()
        .unwrap();
    let u =
        call(json!({"op": "uploadStart", "id": root, "name": "a.txt", "size": 5, "mtimeMs": 0}));
    let saved = seal_and_send(u["upload"].as_str().unwrap(), 0, b"first");
    // Every device of the vault has this key.
    assert!(crypto::open(&saved, &[&keys.catalog], 1 << 20).is_err());
    let plain = crypto::open(&saved, &[&keys.device_unwrap], 1 << 20).unwrap();
    let old = crypto::seal(&plain, &[&keys.catalog.recipient()]);

    // A device joins and is removed, which changes the keys.
    let other = Page::new();
    other.call(connect);
    let asked = other.call(json!({"op": "pair", "label": "two"}));
    call(
        json!({"op": "approvePairing", "request": asked["request"], "label": "two", "code": asked["fingerprint"]}),
    );
    assert_eq!(other.call(json!({"op": "pairStatus"}))["state"], "paired");
    let device = other.call(json!({"op": "status"}))["deviceId"].clone();
    call(json!({"op": "prepareKeys"}));
    call(json!({"op": "revokeDevice", "device": device}));
    other.close();
    for kept in [saved, old] {
        let r = try_call(json!({"op": "uploadResume"}), &kept).unwrap().0;
        assert_eq!(r["confirmed"], json!([true]));
    }
}

/// A shared folder over the page's interface: two accounts, a role that the
/// signed invitation gives, a removal, and the secret of the other keys.
#[test]
fn a_person_joins_a_shared_folder_in_a_browser() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let connect =
        |who: &str| json!({"op": "connect", "base": w.service.url, "token": w.idp.token(who)});
    let own = Page::new();
    own.call(connect("owner"));
    own.call(json!({"op": "createVault", "label": "desk"}));

    call(connect("owner"));
    let made = call(json!({"op": "createVault", "label": "desk", "shared": true}));
    let vault = made["vaultId"].clone();
    let root = call(json!({"op": "vault"}))["root"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(call(json!({"op": "vault"}))["person"], Value::Null);
    let theirs = upload(&root, "plan.txt", b"the plan", "ask").unwrap()["id"].clone();
    // Only the shared one is listed as shared, and the page of the own files
    // sees the same list.
    let list = own.call(json!({"op": "memberships"}));
    assert_eq!(list["shared"], json!([{"vaultId": vault, "role": "owner"}]));

    let i = call(json!({"op": "invite", "name": "Robin", "role": "contribute"}));
    let guest = Page::new();
    guest.call(connect("guest"));
    let ask = json!({"op": "pair", "label": "laptop", "vaultId": vault, "role": "contribute"});
    assert!(guest.ask(ask.clone(), &[]).is_err(), "no member yet");
    let joined = guest.call(json!({"op": "acceptInvitation", "code": i["code"]}));
    assert_eq!(joined, json!({"vaultId": vault, "role": "contribute"}));
    let asked = guest.call(ask);
    let approve = |code: &Value| {
        json!({"op": "approvePairing", "request": asked["request"], "label": "laptop",
               "code": code, "owner": true})
    };
    // Another code than the one the device shows approves nothing.
    assert!(try_call(approve(&json!("AAAAA AAAAA AAAAA AAAAA")), &[]).is_err());
    assert_eq!(guest.call(json!({"op": "pairStatus"}))["state"], "pending");
    // The page asked for an owner device: the role of the invitation counts.
    call(approve(&asked["fingerprint"]));
    assert_eq!(guest.call(json!({"op": "pairStatus"}))["state"], "paired");
    let v = guest.call(json!({"op": "vault"}));
    assert_eq!(
        (&v["owner"], &v["person"]["role"]),
        (&json!(false), &json!("contribute"))
    );
    assert_eq!(
        names(&guest.call(json!({"op": "folder", "id": root}))),
        ["plan.txt"]
    );
    guest.call(json!({"op": "newFolder", "name": "From Robin"}));
    let purge = json!({"op": "purgeItem", "id": theirs, "name": "plan.txt"});
    assert!(guest.ask(purge, &[]).is_err());
    let invite = json!({"op": "invite", "name": "Kim", "role": "read"});
    assert!(guest.ask(invite, &[]).is_err());

    call(json!({"op": "refresh"}));
    let p = call(json!({"op": "people"}));
    assert_eq!(p["people"][0]["name"], "Robin");
    assert_eq!(p["people"][0]["devices"][0]["label"], "laptop");

    // The removal ends every device in one step; the own vault is as before.
    let gone = call(json!({"op": "removePerson", "member": i["member"]}));
    assert_eq!(gone["devices"], 1);
    assert!(guest.ask(json!({"op": "refresh"}), &[]).is_err());
    assert_eq!(
        guest.call(json!({"op": "memberships"}))["shared"],
        json!([])
    );
    own.call(json!({"op": "refresh"}));

    let sealed =
        call(json!({"op": "sealRing", "secret": "s1", "passphrase": "unlock", "workFactor": 10}));
    let open = |p: &str| {
        try_call(
            json!({"op": "openRing", "sealed": sealed["sealed"], "passphrase": p}),
            &[],
        )
    };
    assert_eq!(open("unlock").unwrap().0["secret"], "s1");
    assert!(open("other").is_err());
}
