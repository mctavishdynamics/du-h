//! Files that the server downloads from the web (RemoteDownload,
//! FetchProtocol): it encrypts them with public keys only, a device signs
//! them into the vault, and a ZIP file can become a folder. Needs
//! DRIVE_TEST_DATABASE_URL.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::pair::join;
use common::site::{Page, Site};
use common::*;
use drive_archive::model::caps;
use drive_archive::Id;
use drive_client::Session;
use drive_fetch::unzip::make::{file, zip, One};
use drive_remote::fetch::{found_shown, Choice, Due, Fetching, Step};
use drive_remote::RemoteStore;
use serde_json::Value;

struct Place {
    w: World,
    port: u16,
    site: Site,
    s: Session,
    store: RemoteStore,
    vault: Id,
    kit: drive_archive::kit::Kit,
}

fn place(limits: &str) -> Option<(Place, Fetcher)> {
    let port = free_port();
    let Some(w) = World::configured("", &format!("{limits}{}", Fetcher::table(port))) else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return None;
    };
    let (s, kit, vault) = new_vault(&w);
    let store = device_store(&w, &s);
    let f = Fetcher::start(&w.service.url, port, true);
    let p = Place {
        w,
        port,
        site: Site::start(),
        s,
        store,
        vault,
        kit,
    };
    Some((p, f))
}

impl Place {
    fn start(&self, link: &str, unzip: bool) -> Id {
        let found = self.store.look_at(self.vault, link).unwrap();
        let choice = self.choice(unzip);
        let info = self.store.start_fetch(&self.s, &found, &choice, None);
        Id::parse_hex(&info.unwrap().fetch_id).unwrap()
    }

    fn choice(&self, unzip: bool) -> Choice {
        Choice {
            folder: self.s.state.root(),
            name: None,
            unzip,
        }
    }

    fn one(&self, id: Id) -> Option<Fetching> {
        let all = self.store.fetches(&self.s).unwrap();
        all.into_iter().find(|f| f.id == id)
    }

    fn wait(&self, id: Id, state: &str) -> Fetching {
        until(&format!("the download is {state}"), || {
            let now = self.one(id).expect("it is listed").info;
            assert!(
                now.state == state || now.state != "failed",
                "it failed: {:?}",
                now.reason
            );
            now.state == state
        });
        self.one(id).unwrap()
    }

    fn finish(&mut self, f: &Fetching) -> Value {
        let store = &self.store;
        finish(store, &mut self.s, f).expect("this device finishes it")
    }

    fn open_sessions(&self) -> usize {
        self.count("SELECT count(*) FROM upload_sessions WHERE state = 'open'")
    }

    fn count(&self, sql: &str) -> usize {
        self.w._rt.block_on(async {
            let pool = sqlx::PgPool::connect(&self.w.db).await.unwrap();
            let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
                .fetch_one(&pool)
                .await
                .unwrap();
            n as usize
        })
    }
}

fn finish(store: &RemoteStore, s: &mut Session, f: &Fetching) -> Option<Value> {
    let mut going = store.finish_fetch(s, f).unwrap()?;
    loop {
        match store.finish_step(s, &mut going, 2).unwrap() {
            Step::More => {}
            Step::Done(v) => return Some(v),
            Step::Again => panic!("it has to start again"),
        }
    }
}

fn read(s: &Session, path: &str) -> Vec<u8> {
    let id = s
        .resolve(path)
        .unwrap_or_else(|e| panic!("{path}: {}", e.message));
    let v = s.catalog.nodes[&id].current_version().unwrap().clone();
    s.read_version(&v).unwrap()
}

#[test]
fn a_link_becomes_a_file_that_every_reader_reads() {
    let Some((mut p, _f)) = place("") else { return };
    // More than two segments, and the website breaks off three times.
    let data = sample(20 << 20, "SECRET-OF-THE-WEB");
    let link = p.site.put(
        "/files/a%20film.bin",
        Page {
            data: Arc::new(data.clone()),
            parts: true,
            breaks: (3 << 20, 3),
            ..Page::default()
        },
    );
    let way = p.site.put(
        "/go",
        Page {
            to: Some("/files/a%20film.bin".into()),
            ..Page::default()
        },
    );
    let found = p.store.look_at(p.vault, &way).unwrap();
    assert_eq!((found.name.as_str(), found.size), ("a film.bin", 20 << 20));
    assert!(found.zip.is_none() && !found.page);

    let id = p.start(&way, false);
    let done = p.wait(id, "fetched");
    assert_eq!(done.shown()["bytes"], 20 << 20);
    assert_eq!(done.due(&p.s), Due::Finish);
    assert!(p.s.resolve("/a film.bin").is_err(), "nobody signed it yet");
    let starts: Vec<u64> = p.site.asked.lock().unwrap().iter().map(|a| a.1).collect();
    assert!(starts.iter().any(|a| *a > 0), "it went on: {starts:?}");

    let told = p.finish(&done);
    assert_eq!(told["name"], "a film.bin");
    assert!(p.one(id).is_none());
    assert_eq!(read(&p.s, "/a film.bin"), data);
    // Both of the recovery readers and a kit, with no server at all.
    assert_eq!(restore_from_root(&p.w, &p.kit, "a film.bin"), data);
    let kit = p.w.dir.path().join("kit.json");
    std::fs::write(&kit, p.kit.render(None, None)).unwrap();
    if let Some(out) = restore_all_with_go(&p.w, &kit) {
        assert!(restored(&out).values().any(|v| *v == data));
    }

    // Neither the storage nor the database nor a log holds the link or the
    // contents.
    let stored = every_stored_byte(&p.w.target);
    assert!(!contains(&stored, b"SECRET-OF-THE-WEB"));
    let log = std::fs::read(p.w.dir.path().join("service.log")).unwrap_or_default();
    assert!(!contains(&log, b"film") && !contains(&log, p.site.url.as_bytes()));

    // The same link again: the name is taken, and nothing is replaced.
    let id = p.start(&link, false);
    let done = p.wait(id, "fetched");
    let name = p.finish(&done)["name"].as_str().unwrap().to_string();
    assert_ne!(name, "a film.bin");
    assert_eq!(read(&p.s, &format!("/{name}")), data);
}

#[test]
fn a_zip_file_becomes_a_folder() {
    let Some((mut p, _f)) = place("") else { return };
    let big = sample(9 << 20, "in the archive");
    let link_entry = One {
        mode: 0o120_777,
        ..file("top/link", b"/etc/passwd")
    };
    let packed = zip(&[
        file("top/", b""),
        file("top/empty/", b""),
        file("top/notes/a.txt", b"hello"),
        file("top/notes/none", b""),
        file("top/big.bin", &big),
        file("top/../../out", b"a trap"),
        link_entry,
    ]);
    let link = p.site.file("/x-1.0.zip", &packed);
    let found = p.store.look_at(p.vault, &link).unwrap();
    let shown = found_shown(&found);
    assert_eq!(shown["zip"]["files"], 3, "{shown}");
    assert_eq!(shown["zip"]["leftOutAll"], 2, "{shown}");
    assert_eq!(shown["zip"]["name"], "top", "{shown}");

    // Unzipped, into a folder with the name that is in it.
    let id = p.start(&link, true);
    let done = p.wait(id, "fetched");
    let told = p.finish(&done);
    assert_eq!((&told["name"], &told["files"]), (&"top".into(), &3.into()));
    assert_eq!(read(&p.s, "/top/notes/a.txt"), b"hello");
    assert_eq!(read(&p.s, "/top/notes/none"), b"");
    assert_eq!(read(&p.s, "/top/big.bin"), big);
    assert!(p.s.resolve("/top/empty").is_ok());
    assert!(p.s.resolve("/top/link").is_err() && p.s.resolve("/out").is_err());

    // Or as it is.
    let id = p.start(&link, false);
    let done = p.wait(id, "fetched");
    p.finish(&done);
    assert_eq!(read(&p.s, "/x-1.0.zip"), packed);

    // A list that lies about a file: nothing of it gets into the vault, and
    // its space is free again.
    let lie = One {
        says: Some(3),
        ..file("b.txt", b"longer than it says")
    };
    let link = p
        .site
        .file("/bad.zip", &zip(&[file("a.txt", b"good"), lie]));
    let id = p.start(&link, true);
    until("it fails", || p.one(id).unwrap().info.state == "failed");
    let f = p.one(id).unwrap();
    assert_eq!(f.info.reason.as_deref(), Some("archiveDamaged"));
    assert_eq!(f.due(&p.s), Due::Nothing);
    assert_eq!(p.open_sessions(), 0);
    p.store.end_fetch(p.vault, id).unwrap();
    assert!(p.one(id).is_none());
}

#[test]
fn any_device_finishes_it_and_only_one() {
    let Some((mut p, f)) = place("") else { return };
    let (_, mut other) = join(&p.w, &mut p.s, p.vault, caps::READ | caps::CONTRIBUTE, None);
    let (reader_keys, mut only_reads) = join(&p.w, &mut p.s, p.vault, caps::READ, None);
    let link = p.site.file("/a.bin", &sample(100_000, "x"));
    let id = p.start(&link, false);
    let done = p.wait(id, "fetched");

    // One that only reads neither sees nor starts any.
    let reads = common::pair::as_device(&p.w, &reader_keys);
    only_reads.reload().unwrap();
    assert!(reads.fetches(&only_reads).is_err());
    assert!(reads.look_at(p.vault, &link).is_err());

    let other_store = {
        let seed: [u8; 32] = hex::decode(&*other.state.device_seed)
            .unwrap()
            .try_into()
            .unwrap();
        p.w.store("owner").with_device(other.state.device(), &seed)
    };
    let theirs = other_store.fetches(&other).unwrap().remove(0);
    assert_eq!(theirs.shown()["name"], "a.bin");
    let held = other_store.finish_fetch(&other, &theirs).unwrap();
    assert!(held.is_some());
    // While it does, this device neither finishes nor ends it.
    assert!(p.store.finish_fetch(&p.s, &done).unwrap().is_none());
    assert!(p.store.end_fetch(p.vault, id).is_err());
    assert_eq!(p.one(id).unwrap().due(&p.s), Due::Nothing);
    // The other one closes and never comes back.
    drop(held);
    p.w.sql("UPDATE fetches SET lease_until = now() - interval '1 second'");
    p.finish(&done);
    other.reload().unwrap();
    assert_eq!(read(&other, "/a.bin").len(), 100_000);
    assert!(
        finish(&other_store, &mut other, &theirs).is_none(),
        "it is over"
    );

    // A device that saved it and stopped before it said so: the next one
    // finds the file and saves no second one.
    let id = p.start(&p.site.file("/b.bin", b"once"), false);
    let done = p.wait(id, "fetched");
    let mut going = p.store.finish_fetch(&p.s, &done).unwrap().unwrap();
    p.w.sql("CREATE RULE stay AS ON DELETE TO fetches DO INSTEAD NOTHING");
    p.store.finish_step(&mut p.s, &mut going, 9).unwrap();
    p.store.finish_step(&mut p.s, &mut going, 9).unwrap();
    p.w.sql("DROP RULE stay ON fetches");
    p.w.sql("UPDATE fetches SET lease_until = now() - interval '1 second'");
    let again = p.one(id).expect("it is still there");
    p.finish(&again);
    let names =
        p.s.catalog
            .nodes
            .values()
            .filter(|n| n.name.starts_with(b"b"));
    assert_eq!(names.count(), 1);

    // The keys of the vault change while a download runs: it starts again
    // with new ones, by itself.
    let data = sample(3 << 20, "slow");
    let link = p.site.put(
        "/slow.bin",
        Page {
            data: Arc::new(data.clone()),
            parts: true,
            slow: Duration::from_millis(20),
            ..Page::default()
        },
    );
    let id = p.start(&link, false);
    p.s.revoke_device(reader_keys.device_id).unwrap();
    let old = p.wait(id, "fetched");
    assert_eq!(old.due(&p.s), Due::Again);
    let new = p.store.fetch_again(&p.s, &old).unwrap();
    assert!(
        p.one(id).is_none(),
        "the new one takes the place of the old one"
    );
    // Of two devices that do this, one is too late.
    assert!(p.store.fetch_again(&p.s, &old).is_err());

    // The fetcher ends: nothing is heard any more, and it starts again.
    let id = Id::parse_hex(&new.fetch_id).unwrap();
    drop(f);
    let lost = p.wait(id, "lost");
    assert_eq!(lost.due(&p.s), Due::Again);
    assert!(p.store.fetch_again(&p.s, &lost).is_err(), "there is none");
    let _f = Fetcher::start(&p.w.service.url, p.port, true);
    let new = p.store.fetch_again(&p.s, &lost).unwrap();
    let done = p.wait(Id::parse_hex(&new.fetch_id).unwrap(), "fetched");
    p.finish(&done);
    assert_eq!(read(&p.s, "/slow.bin"), data);
    assert_eq!(p.store.fetches(&p.s).unwrap().len(), 0);
}

#[test]
fn a_cancel_a_full_vault_and_a_private_address() {
    let Some((mut p, f)) = place("quota_bytes = 30_000_000\n") else {
        return;
    };
    let slow = Page {
        data: Arc::new(sample(20 << 20, "slow")),
        parts: true,
        slow: Duration::from_millis(30),
        ..Page::default()
    };
    let link = p.site.put("/slow.bin", slow);
    let id = p.start(&link, false);
    until("something arrives", || p.one(id).unwrap().info.bytes > 0);
    // Its whole space is reserved, so a second one has none.
    let found = p.store.look_at(p.vault, &link).unwrap();
    let full = p.store.start_fetch(&p.s, &found, &p.choice(false), None);
    let e = full.unwrap_err().message;
    assert!(e.contains("free space"), "{e}");
    assert_eq!(p.store.fetches(&p.s).unwrap().len(), 1);

    p.store.end_fetch(p.vault, id).unwrap();
    assert!(p.one(id).is_none());
    assert_eq!(p.open_sessions(), 0);
    // It hears of it and asks the website for nothing more; the space is free.
    let id = p.start(&p.site.file("/next.bin", &sample(20 << 20, "next")), false);
    let done = p.wait(id, "fetched");
    p.finish(&done);

    // What a person can do about a link that gives nothing.
    for (link, words) in [
        (format!("{}/none", p.site.url), "no file at this link"),
        ("ftp://example.org/a".into(), "not a link"),
        ("http://127.0.0.1:1/a".into(), "does not answer"),
    ] {
        let e = p.store.look_at(p.vault, &link).unwrap_err().message;
        assert!(e.contains(words), "{link}: {e}");
    }

    // As it runs on a server, it reaches nothing inside the network.
    drop(f);
    let f = Fetcher::start(&p.w.service.url, p.port, false);
    let metadata = "http://169.254.169.254/latest/meta-data".to_string();
    for link in [
        link,
        metadata,
        "http://localhost/".into(),
        "http://[::1]/".into(),
    ] {
        let e = p.store.look_at(p.vault, &link).unwrap_err().message;
        assert!(e.contains("public addresses"), "{link}: {e}");
    }
    // Without one, the server offers nothing.
    drop(f);
    assert_eq!(p.store.fetcher(p.vault).unwrap(), None);
}

/// Somebody who made up a ticket, and one whose download is over.
#[test]
fn a_ticket_is_for_one_running_download() {
    let Some((p, _f)) = place("") else { return };
    let id = p.start(&p.site.file("/a.bin", b"small"), false);
    p.wait(id, "fetched");
    let none = "0".repeat(64);
    for (method, path) in [
        ("POST", "news"),
        ("POST", "0/facts"),
        ("PUT", "0/segments/0?attempt=00000000000000000000000000000000&object=00000000000000000000000000000000&length=1&digest=0000000000000000000000000000000000000000000000000000000000000000"),
    ] {
        let url = format!("{}/v1/fetch-objects/{none}/{path}", p.w.service.url);
        match ureq::request(method, &url).send_bytes(b"{}") {
            Err(ureq::Error::Status(404, _)) => {}
            other => panic!("{method} {path}: {other:?}"),
        }
    }
    // The database has the digest of a ticket, and a record that only the
    // vault opens.
    assert_eq!(p.count("SELECT count(*) FROM fetches WHERE length(ticket_digest) = 32 AND position('small'::bytea in record) = 0 AND position('http'::bytea in record) = 0"), 1);
}

fn listed(desk: &Desk, path: &str) -> Vec<String> {
    let r = desk.ok(&["ls", path]);
    let all = r["entries"].as_array().unwrap().iter();
    let mut names: Vec<String> = all
        .map(|e| e["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

/// A computer whose window is closed: its daemon saves what has arrived, also
/// what another device began, and starts a lost one again.
#[test]
fn the_command_line_starts_one_and_the_daemon_saves_it() {
    let port = free_port();
    let Some(w) = World::configured("", &Fetcher::table(port)) else {
        return skip("DRIVE_TEST_DATABASE_URL is not set");
    };
    let site = Site::start();
    let desk = Desk::with(&w, &[("DRIVE_MEDIA", "off")]);
    let link = site.file(
        "/x.zip",
        &zip(&[file("a.txt", b"one"), file("d/b.txt", b"two")]),
    );
    // Nobody listens yet.
    let e = desk.refused(&["fetch", "start", &link]);
    assert!(e.contains("does not download from the web"), "{e}");
    let f = Fetcher::start(&w.service.url, port, true);

    let e = desk.refused(&["fetch", "start", &link]);
    assert!(e.contains("--unzip or --keep-zip"), "{e}");
    let done = desk.ok(&["fetch", "start", &link, "/", "--unzip", "--wait"]);
    assert_eq!(done["name"], "x", "{done}");
    assert_eq!(listed(&desk, "/"), ["x"]);
    assert_eq!(listed(&desk, "/x"), ["a.txt", "d"]);
    desk.ok(&[
        "fetch",
        "start",
        &link,
        "/x/d",
        "--keep-zip",
        "--name",
        "kept.zip",
        "--wait",
    ]);
    assert_eq!(listed(&desk, "/x/d"), ["b.txt", "kept.zip"]);

    // One that the fetcher lost comes back by itself with the next one.
    let slow = Page {
        data: Arc::new(sample(6 << 20, "slow")),
        parts: true,
        slow: Duration::from_millis(80),
        ..Page::default()
    };
    let link = site.put("/slow.bin", slow);
    let one = desk.ok(&["fetch", "start", &link]);
    let id = one["id"].as_str().unwrap().to_string();
    let all = desk.ok(&["fetch", "list"]);
    assert_eq!(all["fetches"][0]["name"], "slow.bin", "{all}");
    drop(f);
    until("it is lost", || {
        desk.ok(&["fetch", "list"])["fetches"][0]["state"] == "lost"
    });
    let _f = Fetcher::start(&w.service.url, port, true);
    let done = desk.ok(&["fetch", "wait", &id[..8]]);
    assert_eq!(done["state"], "saved", "{done}");
    assert!(listed(&desk, "/").contains(&"slow.bin".to_string()));

    // A cancel, and a wait for what is not there.
    let one = desk.ok(&["fetch", "start", &link, "--name", "never.bin"]);
    let id = one["id"].as_str().unwrap();
    desk.ok(&["fetch", "cancel", &id[..8]]);
    assert_eq!(
        desk.ok(&["fetch", "list"])["fetches"],
        serde_json::json!([])
    );
    desk.refused(&["fetch", "start", &format!("{}/none", site.url)]);
}
