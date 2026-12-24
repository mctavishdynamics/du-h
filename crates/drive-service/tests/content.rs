//! Search in the content of files (LocalSearch): the words of texts, PDFs
//! and office documents and the tags of pictures, extracted in the sandbox,
//! shared as encrypted fragments, found on every device; a rebuild beside
//! the search; fragments of a revoked worker and of purged files are gone;
//! nothing of it reaches the service in the clear. Needs
//! DRIVE_TEST_DATABASE_URL, bubblewrap, FFmpeg and Poppler.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use drive_archive::model::caps;
use drive_archive::model::Bootstrap;
use drive_archive::Id;
use drive_client::content::{versions, Added, ContentIndex, Fragment, CONTENT_INDEX, INDEX};
use drive_client::pairing::{complete_pairing, fingerprint, PairingKeys};
use drive_client::Session;
use drive_protocol as wire;
use drive_remote::{media_job, VaultStore};
use serde_json::Value;

fn s(p: &Path) -> String {
    p.display().to_string()
}

struct Setup {
    w: World,
    bin: PathBuf,
}

impl Setup {
    fn new() -> Option<Self> {
        for tool in ["bwrap", "ffmpeg", "pdftotext"] {
            if !Path::new("/usr/bin").join(tool).exists() {
                skip(&format!("{tool} is missing"));
                return None;
            }
        }
        let Some(w) = World::configured("", "job_lease_seconds = 3\n") else {
            skip("DRIVE_TEST_DATABASE_URL is not set");
            return None;
        };
        fs::write(w.dir.path().join("token"), w.idp.token("owner")).unwrap();
        fs::write(w.dir.path().join("pass"), "content passphrase\n").unwrap();
        let bin = workspace_bin("drive-daemon", "drive");
        Some(Self { w, bin })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.w.dir.path().join(name)
    }

    fn owner(&self, env: &[(&str, &str)]) -> DaemonProc {
        let d = DaemonProc::spawn_with(&self.bin, &self.path("owner"), "", &[], env);
        ok(
            &d,
            &[
                "create-vault",
                "--service",
                &self.w.service.url,
                "--token-file",
                &s(&self.path("token")),
                "--passphrase-file",
                &s(&self.path("pass")),
                "--kit-out",
                &s(&self.path("kit")),
                "--label",
                "desktop",
            ],
        );
        d
    }

    fn worker(&self, owner: &DaemonProc, name: &str) -> (DaemonProc, String) {
        let d = DaemonProc::spawn_with(&self.bin, &self.path(name), "", &["--worker"], &[]);
        let asked = ok(
            &d,
            &[
                "pair",
                "--service",
                &self.w.service.url,
                "--token-file",
                &s(&self.path("token")),
                "--passphrase-file",
                &s(&self.path("pass")),
                "--label",
                name,
                "--capabilities",
                "read,derive",
            ],
        );
        ok(
            owner,
            &[
                "approve",
                asked["request"].as_str().unwrap(),
                "--code",
                asked["fingerprint"].as_str().unwrap(),
                "--label",
                name,
                "--capabilities",
                "read,derive",
            ],
        );
        ok(&d, &["pair-wait", "--timeout", "30"]);
        let devices = ok(owner, &["devices"]);
        let id = devices["devices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["label"] == name)
            .unwrap()["device"]
            .as_str()
            .unwrap()
            .to_string();
        (d, id)
    }
}

fn ok(d: &DaemonProc, args: &[&str]) -> Value {
    let (code, r) = d.cli(args);
    assert_eq!(code, 0, "{args:?}: {r}");
    r
}

fn found(d: &DaemonProc, terms: &[&str]) -> Vec<(String, String)> {
    let r = ok(d, &[&["search"], terms].concat());
    let list = r["results"].as_array().unwrap().iter();
    list.map(|x| {
        let within = x["within"].as_str().unwrap_or("");
        (x["path"].as_str().unwrap().into(), within.into())
    })
    .collect()
}

fn wait(what: &str, d: &DaemonProc, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !f() {
        if Instant::now() > end {
            let log = fs::read_to_string(d.home.join("daemon.log")).unwrap_or_default();
            panic!("timed out: {what}\n{}\n{log}", ok(d, &["index"]));
        }
        lasts(Duration::from_millis(200));
    }
}

/// A PDF of one page with this text.
fn pdf(text: &str, title: &str) -> Vec<u8> {
    let stream = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        format!("<< /Title ({title}) >>"),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut at = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        at.push(out.len());
        out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).bytes());
    for a in at {
        out.extend(format!("{a:010} 00000 n \n").bytes());
    }
    out.extend(
        format!("trailer << /Size 7 /Root 1 0 R /Info 6 0 R >>\nstartxref\n{xref}\n%%EOF\n")
            .bytes(),
    );
    out
}

/// A document of an office program with its text stored as it is.
fn docx(text: &str) -> Vec<u8> {
    let xml = format!(
        "<w:document><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"
    );
    let name = "word/document.xml";
    let sizes: Vec<u8> = [0u32, xml.len() as u32, xml.len() as u32]
        .iter()
        .flat_map(|n| n.to_le_bytes())
        .collect();
    let mut out = b"PK\x03\x04\x14\0\0\0\0\0\0\0\0\0".to_vec();
    out.extend(&sizes);
    out.extend((name.len() as u32).to_le_bytes());
    out.extend(name.bytes().chain(xml.bytes()));
    let at = out.len() as u32;
    out.extend(b"PK\x01\x02\x14\0\x14\0\0\0\0\0\0\0\0\0");
    out.extend(&sizes);
    out.extend((name.len() as u16).to_le_bytes());
    out.extend([0; 16]);
    out.extend(name.bytes());
    let list = out.len() as u32 - at;
    out.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
    out.extend(list.to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    out
}

#[test]
fn a_search_finds_what_files_hold_on_every_device() {
    let Some(t) = Setup::new() else { return };
    let files = t.path("files");
    fs::create_dir_all(&files).unwrap();
    let put = |name: &str, bytes: &[u8]| {
        fs::write(files.join(name), bytes).unwrap();
        s(&files.join(name))
    };
    let owner = t.owner(&[]);
    let all = [
        put(
            "notes.md",
            "# Plans\n\nVisit the ZEPPELINMUSEUM in May.\n".as_bytes(),
        ),
        put(
            "letter.pdf",
            &pdf("The quokkafactor of the lease", "Tenancy"),
        ),
        put("report.docx", &docx("Kumquatmarge rises")),
        put("broken.pdf", b"%PDF-1.4 and then nothing"),
        put("plain.bin", b"wombatium is in no text"),
    ];
    let song = files.join("song.mp3");
    let st = Command::new("/usr/bin/ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine",
            "-t",
            "3",
        ])
        .args(["-metadata", "artist=The Narwhalettes", &s(&song)])
        .status()
        .unwrap();
    assert!(st.success());
    for f in all.iter().chain([&s(&song)]) {
        ok(&owner, &["upload", f, "/", "--wait"]);
    }
    let one = |p: &str, w: &str| vec![(p.to_string(), w.to_string())];
    // The uploading device extracts at once.
    wait("the fields", &owner, || {
        let c = &ok(&owner, &["index"])["coverage"]["content"];
        c["indexed"] == c["covered"]
    });
    assert_eq!(found(&owner, &["zeppelin"]), one("/notes.md", "text"));
    assert_eq!(
        found(&owner, &["QuokkaFactor", "lease"]),
        one("/letter.pdf", "text")
    );
    assert_eq!(found(&owner, &["tenancy"]), one("/letter.pdf", "title"));
    assert_eq!(found(&owner, &["kumquat"]), one("/report.docx", "text"));
    assert_eq!(found(&owner, &["narwhalettes"]), one("/song.mp3", "artist"));
    // A term of the name and one of the content together.
    assert_eq!(
        found(&owner, &["letter", "quokka"]),
        one("/letter.pdf", "text")
    );
    // A file whose kind is not covered is found by its name alone.
    assert!(found(&owner, &["wombatium"]).is_empty());
    let c = ok(&owner, &["index"])["coverage"]["content"].clone();
    assert_eq!(
        (&c["covered"], &c["indexed"]),
        (&5.into(), &5.into()),
        "{c}"
    );

    // Another device finds the same, from the fragments alone.
    let (second, _) = t.worker(&owner, "second");
    assert_eq!(found(&second, &["zeppelin"]), one("/notes.md", "text"));
    // After a lock nothing answers, and after the unlock all is there again.
    ok(&second, &["lock"]);
    assert_ne!(second.cli(&["search", "zeppelin"]).0, 0);
    ok(
        &second,
        &["unlock", "--passphrase-file", &s(&t.path("pass"))],
    );
    assert_eq!(found(&second, &["zeppelin"]), one("/notes.md", "text"));

    // Neither the service nor the disk of a device holds a word of it.
    let mut stored = every_stored_byte(&t.w.target);
    for home in ["owner", "second"] {
        stored.extend(every_stored_byte(&t.path(home).join("state")));
    }
    for word in ["zeppelin", "ZEPPELIN", "quokka", "Kumquat", "Narwhal"] {
        assert!(!contains(&stored, word.as_bytes()), "{word}");
    }

    // A purge takes the fragment from the service and from every device.
    ok(&owner, &["purge", "/notes.md", "--live", "--yes"]);
    ok(&owner, &["gc", "plan"]);
    ok(&second, &["ls", "/"]);
    for d in [&owner, &second] {
        assert!(found(d, &["zeppelin"]).is_empty());
        let count = || {
            let of_vault = fs::read_dir(d.home.join("state/index")).unwrap();
            let one = of_vault.flatten().next().unwrap();
            fs::read_dir(one.path()).unwrap().count()
        };
        wait("the files of the fragments", d, || {
            let _ = found(d, &["x"]);
            count() == 5
        });
    }
}

#[test]
fn a_rebuild_runs_beside_the_search_and_a_revoked_worker_counts_for_nothing() {
    let Some(t) = Setup::new() else { return };
    // The owner has no decoders: it leaves the work to others.
    let owner = t.owner(&[("DRIVE_MEDIA", "off"), ("DRIVE_TEST_INDEX_SLOW", "1")]);
    let note = t.path("note.txt");
    fs::write(&note, "pangolinade recipe").unwrap();
    ok(&owner, &["upload", &s(&note), "/", "--wait"]);
    // Nobody indexed it: the answer says so.
    let r = ok(&owner, &["search", "pangolinade"]);
    assert_eq!(r["total"], 0, "{r}");
    let c = &r["coverage"]["content"];
    assert_eq!(
        (&c["covered"], &c["indexed"]),
        (&1.into(), &0.into()),
        "{r}"
    );

    let (worker, id) = t.worker(&owner, "worker");
    ok(&owner, &["index", "--rebuild"]);
    wait("the fragment of the worker", &owner, || {
        !found(&owner, &["pangolinade"]).is_empty()
    });

    // While a rebuild runs, the former index answers.
    let state = ok(&owner, &["index", "--rebuild"]);
    assert_eq!(state["index"]["rebuilding"], true, "{state}");
    let began = Instant::now();
    let v = drive_daemon::ipc::call(
        &drive_daemon::paths::Paths {
            state: owner.home.join("state"),
            runtime: owner.home.join("run"),
        },
        serde_json::json!({"op": "view", "view": "search", "params": {"query": "pangolinade"}}),
    )
    .unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "the search waited"
    );
    assert_eq!(v["index"]["rebuilding"], true, "{v}");
    assert_eq!(v["entries"][0]["within"], "text", "{v}");
    let done = ok(&owner, &["index", "--wait"]);
    assert_eq!(done["index"]["rebuilding"], false, "{done}");
    assert_eq!(found(&owner, &["pangolinade"]).len(), 1);

    // The worker is revoked: what it extracted finds nothing any more, on
    // no device, also from the memory and the disk of one that had it.
    drop(worker);
    ok(&owner, &["revoke", &id, "--yes"]);
    assert!(found(&owner, &["pangolinade"]).is_empty());
    ok(&owner, &["lock"]);
    ok(
        &owner,
        &["unlock", "--passphrase-file", &s(&t.path("pass"))],
    );
    assert!(found(&owner, &["pangolinade"]).is_empty());
    // Another worker extracts it again.
    let (_other, _) = t.worker(&owner, "other");
    ok(&owner, &["index", "--rebuild"]);
    wait("the fragment of the other worker", &owner, || {
        !found(&owner, &["pangolinade"]).is_empty()
    });
}

/// A device of the same person joins the vault of `owner`.
fn join(w: &World, owner: &mut Session, capabilities: u64) -> Session {
    let keys = PairingKeys::generate();
    let remote = || {
        w.store("owner")
            .with_device(keys.device_id, &keys.signing.seed())
    };
    let created = remote()
        .create_pairing(&wire::CreatePairing {
            vault_id: None,
            device_id: keys.device_id.hex(),
            signing_key: hex::encode(keys.signing.public()),
            unwrap_recipient: keys.unwrap_recipient(),
            platform: "linux".into(),
            capabilities,
            code_version: drive_client::pairing::CODE_VERSION,
        })
        .unwrap();
    let (bootstrap, _) = Bootstrap::open(&created.bootstrap).unwrap();
    let request = Id::parse_hex(&created.request_id).unwrap();
    let code = fingerprint(
        &bootstrap.trust_anchor,
        request,
        keys.device_id,
        &keys.signing.public(),
        &keys.unwrap_recipient(),
    );
    let of_owner = device_store(w, owner);
    drive_remote::approve_pairing(
        owner,
        &of_owner,
        request,
        &code,
        "worker",
        Some(capabilities),
    )
    .unwrap();
    let info = remote().get_pairing(request).unwrap();
    let vault = owner.state.vault();
    let store = || {
        Arc::new(VaultStore {
            remote: remote(),
            vault,
        })
    };
    let state = complete_pairing(
        store(),
        &keys,
        bootstrap.trust_anchor,
        vault,
        Id::parse_hex(info.grant_id.as_deref().unwrap()).unwrap(),
        &wire::b64::decode(info.envelope.as_deref().unwrap()).unwrap(),
        "worker",
        clock,
    )
    .unwrap();
    Session::open(store(), state, clock).unwrap()
}

#[test]
fn the_service_serves_no_fragment_of_a_revoked_worker_and_takes_none() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let (mut s, _kit, vault) = new_vault(&w);
    add_file(&mut s, "note.txt", b"a note");
    add_file(&mut s, "other.txt", b"another");
    let worker = join(&w, &mut s, caps::READ | caps::DERIVE);
    s.refresh().unwrap();
    let dev = device_store(&w, &s);
    let theirs = device_store(&w, &worker);
    let fragment = |s: &Session, name: &str| {
        let v = &s.catalog.nodes[&s.resolve(name).unwrap()].versions[0];
        let mut f = Fragment::default();
        f.words("pangolinade");
        let key = media_job(v, CONTENT_INDEX).key();
        s.seal_sidecar(v, CONTENT_INDEX, INDEX, key, &f.sidecar())
    };
    theirs
        .publish_sidecars(vault, vec![fragment(&worker, "/note.txt")])
        .unwrap();
    let page = dev.fragments(vault, "").unwrap();
    assert_eq!(page.sidecars.len(), 1);
    // A device that holds the fragment uses it only while its signer may
    // derive.
    let record = page.sidecars[0].record.clone();
    let mut content = ContentIndex::default();
    assert_eq!(content.add(&s, &versions(&s), &record), Added::New);
    let found = |s: &Session, content: &ContentIndex| {
        let mut index = drive_client::search::SearchIndex::build(&s.catalog);
        index.attach(s, content);
        index.find("pangolinade", false, 10).1
    };
    assert_eq!(found(&s, &content), 1);

    let late = fragment(&worker, "/other.txt");
    s.revoke_device(worker.state.device()).unwrap();
    assert!(dev.fragments(vault, "").unwrap().sidecars.is_empty());
    theirs
        .publish_sidecars(vault, vec![late.clone()])
        .unwrap_err();
    // Also when another device hands it in.
    dev.publish_sidecars(vault, vec![late.clone()]).unwrap_err();
    assert_eq!(found(&s, &content), 0);
    for r in [&record, &late] {
        let mut fresh = ContentIndex::default();
        assert_eq!(fresh.add(&s, &versions(&s), r), Added::Refused);
    }
    // One of a device in good standing takes its place.
    dev.publish_sidecars(vault, vec![fragment(&s, "/note.txt")])
        .unwrap();
    let page = dev.fragments(vault, "").unwrap();
    assert_eq!(page.sidecars.len(), 1);
    assert_eq!(
        content.add(&s, &versions(&s), &page.sidecars[0].record),
        Added::New
    );
    assert_eq!(found(&s, &content), 1);
}
