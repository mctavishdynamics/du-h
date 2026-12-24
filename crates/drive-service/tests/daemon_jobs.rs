//! Jobs that wait for the person or that a stop cut in two, and the previews
//! that an upload leaves behind. Needs DRIVE_TEST_DATABASE_URL; the previews
//! also bubblewrap and FFmpeg.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use common::*;
use drive_client::media::{Recipe, IMAGE_PREVIEWS};
use drive_remote::media_job;
use serde_json::{json, Value};

const PHONE: &[u8] = include_bytes!("fixtures/phone.heic");

fn world() -> Option<World> {
    let w = World::new();
    if w.is_none() {
        skip("DRIVE_TEST_DATABASE_URL is not set");
    }
    w
}

fn media_world() -> Option<World> {
    if !Path::new("/usr/bin/bwrap").exists() || !Path::new("/usr/bin/ffmpeg").exists() {
        skip("bubblewrap or FFmpeg is missing");
        return None;
    }
    world()
}

fn ffmpeg(args: &[&str]) -> Vec<u8> {
    let out = Command::new("/usr/bin/ffmpeg")
        .args(["-loglevel", "error", "-y"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}");
    out.stdout
}

/// Waits for the thumbnail of a file that `is` what the test wants.
fn thumbnail(desk: &Desk, path: &str, is: impl Fn(&Value) -> bool) -> (Value, String) {
    let end = Instant::now() + Duration::from_secs(60);
    let out = desk.at("shown.jpg");
    loop {
        let _ = fs::remove_file(&out);
        let r = desk.ok(&["preview", path, "--out", &out]);
        if r["state"] == "ready" && is(&r) {
            return (r, out);
        }
        assert!(Instant::now() < end, "no thumbnail of {path}: {r}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The colours in the corners of a picture.
fn corners(file: &str) -> Vec<String> {
    let px = ffmpeg(&[
        "-i",
        file,
        "-vf",
        "scale=12:12:flags=area,format=rgb24",
        "-f",
        "rawvideo",
        "-",
    ]);
    let name = |x: usize, y: usize| {
        let p = &px[(y * 12 + x) * 3..][..3];
        p.iter()
            .map(|c| {
                if *c > 200 {
                    '1'
                } else if *c < 55 {
                    '0'
                } else {
                    '?'
                }
            })
            .collect::<String>()
    };
    vec![name(0, 0), name(11, 0), name(0, 11), name(11, 11)]
}

#[test]
fn a_blocked_job_goes_on_at_another_place() {
    let Some(w) = world() else { return };
    let desk = Desk::new(&w);
    desk.ok(&["mkdir", "/Gone"]);
    desk.ok(&["mkdir", "/New"]);
    desk.ok(&["limit", "--upload", "1500k"]);
    let data = sample(5 << 20, "long");
    let f = desk.file("long.bin", &data);
    let up = desk.ok(&["upload", &f, "/Gone"])["job"].as_i64().unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while desk.job(up)["segmentsSent"].as_u64().unwrap() < 2 {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(50));
    }
    desk.ok(&["trash", "/Gone"]);
    desk.wait(up, "blocked");
    let sent = desk.job(up)["segmentsSent"].as_u64().unwrap();
    let why = desk.refused(&["redirect", &up.to_string(), "--to", "/Missing"]);
    assert!(why.contains("Missing"), "{why}");
    desk.ok(&["limit", "--upload", "none"]);
    desk.ok(&[
        "redirect",
        &up.to_string(),
        "--to",
        "/New",
        "--name",
        "b.bin",
    ]);
    desk.wait(up, "complete");
    // Five parts in all: none went twice.
    assert_eq!(desk.job(up)["segmentsSent"], 5, "{sent} before");

    // One whose name is taken meanwhile stays beside it.
    desk.ok(&["mkdir", "/Two"]);
    desk.ok(&["limit", "--upload", "1500k"]);
    let up = desk.ok(&["upload", &f, "/Two", "--on-collision", "keep-both"])["job"].clone();
    let up = up.as_i64().unwrap();
    desk.wait(up, "transferring");
    desk.ok(&["mkdir", "/Two/long.bin"]);
    desk.ok(&["limit", "--upload", "none"]);
    desk.wait(up, "blocked");
    let r = desk
        .call(json!({"op": "redirect", "job": up, "keepBoth": true}))
        .unwrap();
    assert_eq!(r["name"], "long (2).bin", "{r}");
    desk.wait(up, "complete");

    // A download whose name is taken meanwhile, to another folder.
    let (one, two) = (desk.folder("one"), desk.folder("two"));
    desk.ok(&["limit", "--download", "1500k"]);
    let down = desk.ok(&["download", "/New/b.bin", &one])["job"]
        .as_i64()
        .unwrap();
    desk.wait(down, "transferring");
    desk.file("one/b.bin", b"mine");
    desk.ok(&["limit", "--download", "none"]);
    desk.wait(down, "blocked");
    let why = desk.refused(&["redirect", &down.to_string(), "--name", "../b"]);
    assert!(why.contains("no name"), "{why}");
    desk.ok(&[
        "redirect",
        &down.to_string(),
        "--to",
        &two,
        "--name",
        "c.bin",
    ]);
    desk.wait(down, "complete");
    assert_eq!(fs::read(desk.at("two/c.bin")).unwrap(), data);
    assert_eq!(desk.entries("two"), ["c.bin"]);
    assert_eq!(desk.entries("one"), ["b.bin"]);
    assert_eq!(fs::read(desk.at("one/b.bin")).unwrap(), b"mine");
}

#[test]
fn a_file_under_both_names_is_complete() {
    let Some(w) = world() else { return };
    let mut desk = Desk::new(&w);
    let f = desk.file("a.bin", &sample(300_000, "a"));
    desk.ok(&["upload", &f, "/", "--wait"]);
    let to = desk.folder("to");
    desk.d.restart("before-rename");
    desk.unlock();
    let id = desk.ok(&["download", "/a.bin", &to])["job"]
        .as_i64()
        .unwrap();
    assert_eq!(desk.d.expect_exit(), 87);
    // A file system without the one step has both names for a moment.
    let partial = desk.at(&format!("to/{}", desk.entries("to")[0]));
    fs::hard_link(partial, desk.at("to/a.bin")).unwrap();
    desk.d.restart("");
    desk.unlock();
    desk.wait(id, "complete");
    assert_eq!(desk.entries("to"), ["a.bin"]);
}

#[test]
fn a_folder_that_does_not_fit_is_refused_as_a_whole() {
    let Some(w) = world() else { return };
    let desk = Desk::with(&w, &[("DRIVE_TEST_FREE_BYTES", "500000")]);
    desk.ok(&["mkdir", "/Big"]);
    for n in ["a", "b"] {
        let f = desk.file(n, &sample(300_000, n));
        desk.ok(&["upload", &f, "/Big", "--wait"]);
    }
    let to = desk.folder("to");
    let jobs = || desk.ok(&["jobs"])["jobs"].as_array().unwrap().len();
    let before = jobs();
    let why = desk.refused(&["download", "/Big", &to]);
    assert!(why.contains("600 kB") && why.contains("500 kB"), "{why}");
    assert_eq!((jobs(), desk.entries("to").len()), (before, 0));
    let r = desk.ok(&["purge", "/Big/b", "--live", "--yes"]);
    assert_eq!(desk.ok(&["download", "/Big", &to])["bytes"], 300_000, "{r}");
}

#[test]
fn previews_survive_a_stop_after_the_upload() {
    let Some(w) = media_world() else { return };
    let mut desk = Desk::new(&w);
    let photo = desk.file("phone.heic", PHONE);
    desk.d.restart("before-previews");
    desk.unlock();
    desk.ok(&["upload", &photo, "/"]);
    assert_eq!(desk.d.expect_exit(), 87);
    desk.d.restart("");
    desk.unlock();
    // The photo of a phone: four tiles, turned to the left, and cut.
    let (r, shown) = thumbnail(&desk, "/phone.heic", |_| true);
    assert_eq!((&r["width"], &r["height"]), (&json!(88), &json!(120)));
    assert_eq!(corners(&shown), ["010", "111", "100", "001"]);
}

#[test]
fn a_black_preview_is_made_again_on_white() {
    let Some(w) = media_world() else { return };
    let mut desk = Desk::with(&w, &[("DRIVE_MEDIA", "off")]);
    let clear = desk.at("clear.png");
    let half = "color=red:s=64x64,format=rgba,geq=r=255:g=0:b=0:a='255*lt(X,32)'";
    ffmpeg(&["-f", "lavfi", "-i", half, "-frames:v", "1", &clear]);
    fs::copy(&clear, desk.at("photo.jpg")).unwrap();
    desk.ok(&["upload", &clear, "/", "--wait"]);
    desk.ok(&["upload", &desk.at("photo.jpg"), "/", "--wait"]);
    // What the daemon of before made of both.
    let s = desk.session(&w);
    let old = Recipe {
        version: 1,
        ..IMAGE_PREVIEWS
    };
    let black = ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "color=black:s=64x64",
        "-frames:v",
        "1",
        "-f",
        "mjpeg",
        "-",
    ]);
    for path in ["/clear.png", "/photo.jpg"] {
        let id = s.resolve(path).unwrap();
        let v = s.catalog.nodes[&id].current_version().unwrap();
        let content = drive_archive::model::SidecarContent {
            content_type: "image/jpeg".into(),
            width: 64,
            height: 64,
            payload: black.clone(),
        };
        let key = media_job(v, old).key();
        let record = s.seal_sidecar(v, old, "thumbnail", key, &content);
        device_store(&w, &s)
            .publish_sidecars(s.state.vault(), vec![record])
            .unwrap();
    }
    // A job of the recipe of before that nobody took.
    let mut s = s;
    add_file(&mut s, "waits.png", &fs::read(&clear).unwrap());
    let id = s.resolve("/waits.png").unwrap();
    let v = s.catalog.nodes[&id].current_version().unwrap();
    device_store(&w, &s)
        .request_derivatives(&s, v, old)
        .unwrap();
    // The old one shows until there is a new one.
    let (r, shown) = thumbnail(&desk, "/clear.png", |_| true);
    assert_eq!(corners(&shown), ["000"; 4], "{r}");
    desk.d.restart("");
    desk.unlock();
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let (_, shown) = thumbnail(&desk, "/clear.png", |_| true);
        let now = corners(&shown);
        if now != ["000"; 4] {
            assert_eq!(now, ["100", "111", "100", "111"]);
            break;
        }
        assert!(Instant::now() < end, "it stays black");
        std::thread::sleep(Duration::from_millis(300));
    }
    // The job of before is done, with the recipe of now.
    let (_, shown) = thumbnail(&desk, "/waits.png", |_| true);
    assert_eq!(corners(&shown), ["100", "111", "100", "111"]);
    // An old one of a JPEG file is as good as a new one.
    let r = desk.ok(&["make-previews"]);
    assert_eq!((&r["pictures"], &r["ready"]), (&json!(3), &json!(3)), "{r}");
    assert_eq!(r["asked"], 0, "{r}");
}

#[test]
fn a_lock_ends_the_work_on_previews() {
    let Some(w) = media_world() else { return };
    let desk = Desk::new(&w);
    let big = desk.at("big.png");
    let noise = "color=gray:s=9000x9000,noise=alls=60";
    ffmpeg(&["-f", "lavfi", "-i", noise, "-frames:v", "1", &big]);
    desk.ok(&["upload", &big, "/", "--wait"]);
    let scratch = desk.d.home.join("state/scratch");
    let left = || fs::read_dir(&scratch).unwrap().count();
    let end = Instant::now() + Duration::from_secs(20);
    while left() == 0 {
        assert!(Instant::now() < end, "no work on previews");
        std::thread::sleep(Duration::from_millis(5));
    }
    desk.ok(&["lock"]);
    assert_eq!(left(), 0);
    desk.unlock();
    thumbnail(&desk, "/big.png", |_| true);
}

/// A lock stops transfers in both directions, moves nothing more while it
/// lasts, and the unlock lets them go on to their end.
#[test]
fn transfers_wait_for_the_unlock() {
    let Some(w) = world() else { return };
    let desk = Desk::new(&w);
    let first = sample(4 << 20, "MARKER-lock-down");
    let second = sample(4 << 20, "MARKER-lock-up");
    desk.ok(&["upload", &desk.file("first.bin", &first), "/", "--wait"]);
    desk.ok(&["limit", "--download", "400K", "--upload", "400K"]);
    let to = desk.folder("to");
    let down = desk.ok(&["download", "/first.bin", &to])["job"]
        .as_i64()
        .unwrap();
    let up = desk.ok(&["upload", &desk.file("second.bin", &second), "/"])["job"]
        .as_i64()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while desk.entries("to").is_empty() {
        assert!(Instant::now() < end, "the download never began");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(desk.ok(&["lock"])["waiting"], 2);
    for job in [down, up] {
        desk.wait(job, "locked");
    }
    let moved = || {
        let size = |f: &String| fs::metadata(desk.dir.join("to").join(f)).unwrap().len();
        desk.entries("to").iter().map(size).sum::<u64>()
    };
    std::thread::sleep(Duration::from_secs(1));
    let before = moved();
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(moved(), before, "a locked device moves no content");
    for job in [down, up] {
        assert_eq!(desk.job(job)["state"], "locked");
    }
    desk.unlock();
    desk.ok(&["limit", "--download", "none", "--upload", "none"]);
    for job in [down, up] {
        desk.wait(job, "complete");
    }
    assert_eq!(fs::read(desk.dir.join("to/first.bin")).unwrap(), first);
}
