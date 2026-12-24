//! What the daemon does when nobody looks: it cleans up each day, tells the
//! desktop session what needs the person, stops serving a file that nobody
//! plays, and renews the account session beside the transfers. Needs
//! DRIVE_TEST_DATABASE_URL.

mod common;

use std::fs;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use common::desk::{Bus, Notices};
use common::*;
use serde_json::{json, Value};

const LIMITS: &str = "deletion_grace_seconds = 2\n";

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn plans(desk: &Desk) -> Vec<Value> {
    let r = desk.ok(&["gc", "list"]);
    r["plans"].as_array().unwrap().clone()
}

fn trash(desk: &Desk) -> Vec<Value> {
    let r = desk
        .call(json!({"op": "view", "view": "trashList", "params": {}}))
        .unwrap();
    r["items"].as_array().unwrap().clone()
}

fn world(limits: &str) -> Option<World> {
    let w = World::configured("", limits);
    if w.is_none() {
        skip("DRIVE_TEST_DATABASE_URL is not set");
    }
    w
}

#[test]
fn a_cleanup_shows_first_and_ends_with_nothing_left() {
    let Some(w) = world(LIMITS) else { return };
    // Expired after a second; the daily cleanup never comes.
    let desk = Desk::with(&w, &[("DRIVE_TEST_PERIODS", "1,1000000000000")]);
    desk.ok(&["mkdir", "/Old"]);
    let f = desk.file("a.bin", &sample(300_000, "old"));
    desk.ok(&["upload", &f, "/Old", "--wait"]);
    desk.ok(&["trash", "/Old/a.bin"]);
    std::thread::sleep(Duration::from_millis(2100));
    let head = desk.ok(&["status"])["head"].clone();
    let r = desk.ok(&["gc", "plan", "--expire-trash"]);
    let item = &r["expiring"][0];
    assert_eq!(
        (&r["preview"], &item["path"], &item["bytes"], &item["kind"]),
        (
            &json!(true),
            &json!("/Old/a.bin"),
            &json!(300_000),
            &json!("file")
        )
    );
    assert_eq!(trash(&desk).len(), 1);
    assert_eq!(desk.ok(&["status"])["head"], head);
    assert!(plans(&desk).is_empty());

    let r = desk.ok(&["gc", "plan", "--expire-trash", "--yes"]);
    assert_eq!(r["expiredFromTrash"], 1, "{r}");
    assert!(trash(&desk).is_empty());
    until("the plan is done", || plans(&desk)[0]["state"] == "done");
    // What is gone is in no later plan.
    let r = desk.ok(&["gc", "plan"]);
    assert!(r["plan"].is_null(), "{r}");
    assert_eq!(plans(&desk).len(), 1);
}

#[test]
fn an_owner_device_cleans_up_by_itself() {
    let Some(w) = world(LIMITS) else { return };
    let desk = Desk::with(&w, &[("DRIVE_TEST_PERIODS", "2,1")]);
    let f = desk.file("a.bin", &sample(300_000, "old"));
    desk.ok(&["upload", &f, "/", "--wait"]);
    let keep = desk.file("keep.bin", &sample(1000, "keep"));
    desk.ok(&["upload", &keep, "/", "--wait"]);
    desk.ok(&["trash", "/a.bin"]);
    assert_eq!(trash(&desk).len(), 1);
    until("the trash is empty", || trash(&desk).is_empty());
    until("the plan is done", || {
        plans(&desk).first().is_some_and(|p| p["state"] == "done")
    });
    // More rounds find nothing.
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(plans(&desk).len(), 1);
    assert!(desk.ok(&["gc", "list"])["automatic"]["at"].is_u64());

    // A halted plan stops everything, also the purge.
    w.sql("UPDATE deletion_plans SET state = 'stale'");
    desk.ok(&["trash", "/keep.bin"]);
    until("it waits", || {
        desk.ok(&["gc", "list"])["automatic"]["waits"].is_string()
    });
    assert_eq!((trash(&desk).len(), plans(&desk).len()), (1, 1));
}

#[test]
fn a_false_date_does_not_empty_the_trash_early() {
    let Some(w) = world(LIMITS) else { return };
    let desk = Desk::with(&w, &[("DRIVE_TEST_PERIODS", "12,1")]);
    let f = desk.file("a.bin", &sample(1000, "a"));
    desk.ok(&["upload", &f, "/", "--wait"]);
    until("a first look", || {
        desk.ok(&["gc", "list"])["automatic"]["at"].is_u64()
    });
    // A device whose clock is three years behind.
    let mut s = desk.session(&w);
    s.clock = || clock() - 3 * 365 * 86400;
    s.trash("/a.bin").unwrap();
    let start = Instant::now();
    until("the item shows", || trash(&desk).len() == 1);
    while start.elapsed() < Duration::from_secs(8) {
        assert_eq!(trash(&desk).len(), 1, "after {:?}", start.elapsed());
        std::thread::sleep(Duration::from_millis(500));
    }
    until("the trash is empty", || trash(&desk).is_empty());
}

#[test]
fn a_blocked_batch_is_announced_once_and_a_short_one_never() {
    let Some(w) = world("") else { return };
    let bus = Bus::start();
    let notices = Notices::start(&bus);
    // The window is a program that notes how it was started.
    let bin = w.dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let note = w.dir.path().join("window");
    let window = bin.join("drive-desktop");
    fs::write(
        &window,
        format!("#!/bin/sh\necho \"$@\" > {}\n", note.display()),
    )
    .unwrap();
    fs::set_permissions(&window, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let desk = Desk::with(
        &w,
        &[
            ("DBUS_SESSION_BUS_ADDRESS", &bus.address),
            ("PATH", &path),
            ("DISPLAY", ":none"),
            ("DRIVE_TEST_BATCH_MS", "3000"),
        ],
    );
    let f = desk.file("short.txt", b"short");
    desk.ok(&["upload", &f, "/", "--wait"]);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(notices.all(), []);

    // Three files in one batch; two of them need the person.
    desk.ok(&["mkdir", "/Gone"]);
    desk.ok(&["limit", "--upload", "1M"]);
    let long = desk.file("long.bin", &sample(4 << 20, "long"));
    let long = desk.ok(&["upload", &long, "/"])["job"].as_i64().unwrap();
    let up = |name: &str| {
        let f = desk.file(name, &sample(2 << 20, name));
        desk.ok(&["upload", &f, "/Gone"])["job"].as_i64().unwrap()
    };
    let (a, b) = (up("a & b.bin"), up("c.bin"));
    desk.wait(a, "transferring");
    desk.ok(&["trash", "/Gone"]);
    desk.wait(a, "blocked");
    desk.wait(b, "blocked");
    desk.wait(long, "complete");
    until("both notices", || notices.all().len() >= 2);
    std::thread::sleep(Duration::from_secs(3));
    let all = notices.all();
    let titles: Vec<&str> = all.iter().map(|n| n.1.as_str()).collect();
    assert_eq!(all.len(), 2, "{titles:?}");
    assert!(all[0].1.contains("need"), "{titles:?}");
    assert_eq!(all[1].1, "A transfer is complete");
    notices.click(all[0].0);
    until("the window", || {
        fs::read_to_string(&note).is_ok_and(|t| t == "--page transfers\n")
    });
}

#[test]
fn a_file_that_nobody_plays_is_not_served() {
    let Some(w) = world("") else { return };
    let desk = Desk::with(&w, &[("DRIVE_TEST_PLAYER_IDLE_MS", "1500")]);
    let f = desk.file("a.mp3", &sample(100_000, "song"));
    desk.ok(&["upload", &f, "/", "--wait"]);
    let url = desk.ok(&["play", "/a.mp3"])["url"].clone();
    let url = url.as_str().unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        let r = ureq::get(url).call().unwrap();
        assert_eq!(r.status(), 200);
        std::thread::sleep(Duration::from_millis(500));
    }
    let at = url.trim_start_matches("http://").split('/').next().unwrap();
    until("the port is closed", || TcpStream::connect(at).is_err());
    desk.ok(&["play", "/a.mp3"]);
}

#[test]
fn a_provider_that_hangs_holds_up_no_transfer() {
    let Some(w) = world("") else { return };
    let mut desk = Desk::new(&w);
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let session = json!({
        "service": w.service.url, "clientId": "desk", "audience": "desk",
        "tokenEndpoint": format!("http://{}/token", silent.local_addr().unwrap()),
        "refreshToken": "refresh", "expiresAt": clock() + 60,
    });
    fs::write(desk.d.home.join("state/account.json"), session.to_string()).unwrap();
    desk.d.restart("");
    desk.unlock();
    let _asked = silent.accept().unwrap();
    let f = desk.file("a.txt", b"goes on");
    let start = Instant::now();
    desk.ok(&["upload", &f, "/", "--wait"]);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
}
