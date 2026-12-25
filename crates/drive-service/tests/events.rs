//! Events of the daemon (DaemonIpc): a client that listens learns of every
//! change without asking, only with the token of the user, and never more
//! than it could ask for. Needs DRIVE_TEST_DATABASE_URL.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use common::*;
use drive_daemon::events::Events;
use drive_daemon::paths::Paths;
use serde_json::{json, Value};

fn paths(d: &Desk) -> Paths {
    Paths {
        state: d.d.home.join("state"),
        runtime: d.d.home.join("run"),
    }
}

/// The events that come from now on.
fn listen(d: &Desk) -> Receiver<Value> {
    let events = Events::open(&paths(d)).unwrap();
    let (to, from) = channel();
    std::thread::spawn(move || {
        for e in events.map_while(Result::ok) {
            if to.send(e).is_err() {
                return;
            }
        }
    });
    from
}

/// Reads on until an event fits, and returns all that came.
fn upto(from: &Receiver<Value>, what: &str, fits: impl Fn(&Value) -> bool) -> Vec<Value> {
    let start = Instant::now();
    let mut seen = Vec::new();
    while start.elapsed() < Duration::from_secs(30) {
        if let Ok(e) = from.recv_timeout(Duration::from_millis(500)) {
            let done = fits(&e);
            seen.push(e);
            if done {
                return seen;
            }
        }
    }
    panic!("never: {what}: {seen:#?}");
}

fn job_is(e: &Value, id: i64, state: &str) -> bool {
    let list = e["jobs"].as_array().into_iter().flatten();
    list.into_iter()
        .any(|j| j["job"] == id && j["state"] == state)
}

#[test]
fn a_listener_learns_of_every_change_without_asking() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let d = Desk::new(&w);
    let first = d.ok(&["upload", &d.file("before.txt", b"1"), "/"])["job"]
        .as_i64()
        .unwrap();
    d.wait(first, "complete");
    // The first events hold everything that there is.
    let from = listen(&d);
    let start = upto(&from, "the start", |e| e["event"] == "jobs");
    assert!(start
        .iter()
        .any(|e| e["event"] == "state" && e["state"]["locked"] == false));
    assert!(job_is(start.last().unwrap(), first, "complete"));

    let id = d.ok(&["upload", &d.file("later.txt", b"2"), "/"])["job"]
        .as_i64()
        .unwrap();
    let seen = upto(&from, "the upload", |e| job_is(e, id, "complete"));
    // Only what changed comes again.
    assert!(
        !seen.iter().any(|e| job_is(e, first, "complete")),
        "{seen:#?}"
    );
    d.call(json!({"op": "forget-jobs", "job": id})).unwrap();
    upto(&from, "the row goes", |e| {
        e["gone"].as_array().is_some_and(|g| g.contains(&json!(id)))
    });

    // The command shows each step once, for a person.
    let mut watch = std::process::Command::new(&d.d.bin)
        .arg("watch")
        .env("DRIVE_HOME", &d.d.home)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = BufReader::new(watch.stdout.take().unwrap()).lines();
    let mut line = || said.next().unwrap().unwrap();
    assert!(line().starts_with("Online, at revision "));
    assert_eq!(line(), format!("Job {first} before.txt: upload complete"));
    let third = d.ok(&["upload", &d.file("third.txt", b"3"), "/"])["job"]
        .as_i64()
        .unwrap();
    let end = format!("Job {third} third.txt: upload complete");
    let shown: Vec<String> = std::iter::repeat_with(&mut line)
        .take_while(|l| *l != end)
        .collect();
    let mut once = shown.clone();
    once.dedup();
    assert_eq!(once, shown, "a line came twice");
    watch.kill().unwrap();
    watch.wait().unwrap();

    // The lock comes at once, and no name comes after it.
    d.ok(&["lock"]);
    let asked = Instant::now();
    upto(&from, "the lock", |e| e["state"]["locked"] == true);
    assert!(asked.elapsed() < Duration::from_secs(5));
    // The same look brings the jobs once more, now without their names.
    let mut seen = upto(&from, "the jobs of a locked daemon", |e| {
        e["event"] == "jobs"
    });
    d.unlock();
    seen.extend(upto(&from, "the unlock", |e| e["state"]["locked"] == false));
    let mut hidden = seen.iter().filter(|e| e["event"] == "jobs");
    let first = hidden.next().unwrap();
    assert!(
        !first["jobs"].as_array().unwrap().is_empty() && !first.to_string().contains("before.txt"),
        "a name after the lock: {first}"
    );
    // Whoever only asks is answered as before.
    assert!(d.ok(&["jobs"])["jobs"].is_array());
}

/// A synchronized folder and the mount are in the state that is told.
#[test]
fn a_listener_learns_of_a_synchronized_folder() {
    let Some(w) = World::new() else {
        return skip("DRIVE_TEST_DATABASE_URL is not set");
    };
    let d = Desk::with(&w, &[("DRIVE_TEST_SYNC_REST_MS", "300")]);
    let from = listen(&d);
    let dir = d.folder("Papers");
    // A program still writes the file, so the folder cannot be done yet.
    let mut file = std::fs::File::create(std::path::Path::new(&dir).join("a.txt")).unwrap();
    file.write_all(b"a").unwrap();
    d.ok(&["sync", "add", &dir, "/Papers"]);
    let is = |e: &Value, state: &str| e["state"]["syncs"][0]["state"] == state;
    upto(&from, "the work", |e| is(e, "working"));
    drop(file);
    upto(&from, "the synchronized folder", |e| {
        is(e, "synced") && e["state"]["syncs"][0]["files"] == 1
    });
    d.ok(&["sync", "pause", &dir]);
    upto(&from, "the pause", |e| is(e, "paused"));
    d.ok(&["sync", "remove", &dir]);
    upto(&from, "its end", |e| e["state"]["syncs"] == json!([]));
}

#[test]
fn nobody_listens_without_the_token_and_a_silent_client_harms_nobody() {
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let d = Desk::new(&w);
    let paths = paths(&d);
    let say = |line: Value| {
        let mut s = UnixStream::connect(paths.socket()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        writeln!(s, "{line}").unwrap();
        BufReader::new(s)
    };
    let read = |r: &mut BufReader<UnixStream>| {
        let mut l = String::new();
        r.read_line(&mut l).map(|_| l)
    };
    let token = std::fs::read_to_string(paths.token()).unwrap();
    for (what, wrong) in [
        ("no token", json!({"op": "subscribe", "v": 1})),
        (
            "a wrong token",
            json!({"op": "subscribe", "v": 1, "token": "0".repeat(token.trim().len())}),
        ),
        (
            "another version",
            json!({"op": "subscribe", "v": 99, "token": token.trim()}),
        ),
    ] {
        let mut r = say(wrong);
        let answer: Value = serde_json::from_str(&read(&mut r).unwrap()).unwrap();
        assert_eq!(answer["ok"], false, "{what}");
        // Nothing follows the refusal.
        r.get_ref()
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert!(
            read(&mut r).map_or(true, |l| l.is_empty()),
            "{what}: an event came"
        );
    }
    // Many that never read: the last ones are refused, the daemon answers all
    // others, and the places come back when they go.
    let ask = json!({"op": "subscribe", "v": 1, "token": token.trim()});
    let mut all: Vec<_> = (0..16).map(|_| say(ask.clone())).collect();
    for r in &mut all {
        assert!(read(r).unwrap().contains("\"events\":true"));
    }
    assert!(Events::open(&paths).err().unwrap().contains("too many"));
    assert!(d.call(json!({"op": "status"})).is_ok());
    drop(all);
    until("the places", || Events::open(&paths).is_ok());
}
