//! How the daemon shares the line (TransferScheduling), and the download of
//! folders. The transfers are really slow here: the limits make them so.
//! Needs DRIVE_TEST_DATABASE_URL; see `common`.

mod common;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use common::*;
use serde_json::Value;

struct Bench {
    w: World,
    d: DaemonProc,
}

impl Bench {
    fn new(limits: &str) -> Option<Self> {
        let w = World::configured("", limits)?;
        let drive = workspace_bin("drive-daemon", "drive");
        let (token, pass) = (w.dir.path().join("token"), w.dir.path().join("pass"));
        fs::write(&token, w.idp.token("owner")).unwrap();
        fs::write(&pass, "a passphrase\n").unwrap();
        let d = DaemonProc::spawn(&drive, &w.dir.path().join("device"), "");
        let b = Self { w, d };
        b.ok(&[
            "create-vault",
            "--service",
            &b.w.service.url,
            "--token-file",
            &s(&token),
            "--passphrase-file",
            &s(&pass),
            "--kit-out",
            &s(&b.w.dir.path().join("kit")),
        ]);
        Some(b)
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (code, r) = self.d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    }

    fn file(&self, name: &str, len: usize) -> String {
        let p = self.w.dir.path().join(name);
        fs::write(&p, sample(len, name)).unwrap();
        s(&p)
    }

    fn job(&self, id: i64) -> Value {
        self.ok(&["jobs"])["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["job"] == id)
            .unwrap()
            .clone()
    }

    fn until(&self, what: &str, id: i64, f: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let j = self.job(id);
            if f(&j) {
                return j;
            }
            assert!(Instant::now() < end, "timed out: {what}: {j}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

const MIB: usize = 1 << 20;

#[test]
fn a_limit_holds_and_a_slow_segment_outlives_its_signature_time() {
    // One segment needs four seconds; a signature is good for two.
    let Some(b) = Bench::new("signature_skew_seconds = 2\n") else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    b.ok(&["limit", "--upload", "256K"]);
    let start = Instant::now();
    let file = b.file("slow.bin", MIB + MIB / 2);
    let job = b.ok(&["upload", &file, "/"])["job"].as_i64().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let speed = b.job(job)["bytesPerSecond"].as_u64().unwrap();
    assert!((150_000..400_000).contains(&speed), "{speed} bytes/s");
    b.ok(&["wait", &job.to_string()]);
    let took = start.elapsed().as_secs_f64();
    assert!((5.0..12.0).contains(&took), "1.5 MiB took {took} s");
    assert_eq!(b.job(job)["segmentsSent"], 2, "nothing was sent twice");

    b.ok(&["limit", "--upload", "none", "--download", "512K"]);
    let start = Instant::now();
    let to = b.w.dir.path().join("in");
    fs::create_dir(&to).unwrap();
    b.ok(&["download", "/slow.bin", &s(&to), "--wait"]);
    let took = start.elapsed().as_secs_f64();
    assert!((2.5..8.0).contains(&took), "the download took {took} s");
    assert_eq!(
        fs::read(to.join("slow.bin")).unwrap(),
        fs::read(&file).unwrap()
    );
}

#[test]
fn a_raised_job_goes_first_and_pausing_acts_at_once() {
    let Some(mut b) = Bench::new("") else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    b.ok(&["limit", "--upload", "512K", "--workers", "1"]);
    let big = b.ok(&["upload", &b.file("big.bin", 4 * MIB), "/"])["job"]
        .as_i64()
        .unwrap();
    // One segment of it is through before the other job comes.
    b.until("the first segment", big, |j| {
        j["confirmedBytes"].as_u64() >= Some(MIB as u64)
    });
    let small = b.ok(&["upload", &b.file("small.bin", MIB), "/"])["job"]
        .as_i64()
        .unwrap();
    b.ok(&["priority", &small.to_string(), "high"]);
    let waits = b.until("the big job makes way", big, |j| j["state"] == "queued");
    assert!(waits["reason"].as_str().unwrap().contains("priority"));
    b.ok(&["wait", &small.to_string()]);
    assert_ne!(b.job(big)["state"], "complete");
    // It goes on by itself, from the segments that are confirmed.
    let moving = b.until("the big job goes on", big, |j| j["state"] == "transferring");
    assert!(moving["confirmedBytes"].as_u64() >= Some(MIB as u64));

    // A pause ends the exchange in the middle of a segment.
    std::thread::sleep(Duration::from_millis(500));
    b.ok(&["pause", &big.to_string()]);
    let end = Instant::now() + Duration::from_secs(1);
    while !b.job(big)["bytesPerSecond"].is_null() {
        assert!(Instant::now() < end, "bytes still move after the pause");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(b.job(big)["state"], "paused");

    // The limit is kept over a restart, and lifting it takes effect.
    b.d.restart("");
    b.ok(&[
        "unlock",
        "--passphrase-file",
        &s(&b.w.dir.path().join("pass")),
    ]);
    assert_eq!(b.ok(&["limit"])["upload"], 512 << 10);
    assert_ne!(b.d.cli(&["limit", "--upload", "1K"]).0, 0);
    assert_ne!(b.d.cli(&["limit", "--workers", "99"]).0, 0);
    b.ok(&["limit", "--upload", "none"]);
    let start = Instant::now();
    b.ok(&["resume", &big.to_string()]);
    b.ok(&["wait", &big.to_string(), "--timeout", "20"]);
    assert!(start.elapsed() < Duration::from_secs(5));
    let sent = b.job(big)["segmentsSent"].as_u64().unwrap();
    assert!(sent <= 10, "confirmed segments were sent again: {sent}");
}

#[test]
fn a_folder_downloads_with_everything_in_it() {
    let Some(b) = Bench::new("") else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    b.ok(&["mkdir", "/Trip"]);
    b.ok(&["mkdir", "/Trip/Day 1"]);
    b.ok(&["mkdir", "/Trip/Empty"]);
    for (name, to) in [("a.txt", "/Trip"), ("b.bin", "/Trip/Day 1")] {
        b.ok(&["upload", &b.file(name, 2 * MIB + 5), to, "--wait"]);
    }
    let gone = b.file("gone.txt", 10);
    b.ok(&["upload", &gone, "/Trip", "--wait"]);
    b.ok(&["trash", "/Trip/gone.txt"]);
    // The folder that is there already stays as it is.
    let to = b.w.dir.path().join("in");
    fs::create_dir_all(to.join("Trip")).unwrap();
    fs::write(to.join("Trip/a.txt"), "mine").unwrap();
    b.ok(&["download", "/Trip", &s(&to), "--wait"]);
    assert_eq!(fs::read(to.join("Trip/a.txt")).unwrap(), b"mine");
    let new = to.join("Trip ~1");
    for (name, at) in [("a.txt", "a.txt"), ("b.bin", "Day 1/b.bin")] {
        assert_eq!(
            fs::read(new.join(at)).unwrap(),
            fs::read(b.w.dir.path().join(name)).unwrap()
        );
    }
    assert!(new.join("Empty").is_dir());
    assert!(!new.join("gone.txt").exists());
}
