//! The smaller streaming copies of videos (VideoPlayback, ProcessingJobs):
//! a worker that dies halfway leaves nothing behind once another attempt
//! wins, the copy plays and seeks through verified pieces, a damaged piece
//! is never served, a revoked worker's copy never plays, and a purge
//! removes it. The device that uploaded a video makes the copy itself.
//! Needs DRIVE_TEST_DATABASE_URL, bubblewrap and FFmpeg.

mod common;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use common::*;
use serde_json::Value;

fn s(p: &Path) -> String {
    p.display().to_string()
}

/// A video with moving noise and sound, so that it needs its bitrate.
fn video(to: &Path, size: &str, seconds: &str, codec: &[&str]) {
    let source = format!("testsrc2=size={size}:rate=30,noise=alls=40:allf=t+u");
    let st = Command::new("/usr/bin/ffmpeg")
        .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", &source])
        .args(["-f", "lavfi", "-i", "sine=frequency=440", "-t", seconds])
        .args(["-pix_fmt", "yuv420p", "-c:a", "aac"])
        .args(codec)
        .arg(to)
        .status()
        .unwrap();
    assert!(st.success());
}

fn get(url: &str, range: Option<&str>) -> (String, Vec<u8>) {
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    let mut c = TcpStream::connect(host).unwrap();
    let range = range.map(|r| format!("Range: {r}\r\n")).unwrap_or_default();
    write!(
        c,
        "GET /{path} HTTP/1.1\r\nHost: {host}\r\n{range}Connection: close\r\n\r\n"
    )
    .unwrap();
    let mut all = Vec::new();
    let _ = c.read_to_end(&mut all);
    let at = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    (
        String::from_utf8_lossy(&all[..at]).into_owned(),
        all[at + 4..].to_vec(),
    )
}

/// The first video stream and the length, as a player sees them.
fn probe(url: &str) -> Value {
    let out = Command::new("/usr/bin/ffprobe")
        .args(["-v", "error", "-of", "json", "-show_entries"])
        .args(["stream=codec_name,width,height:format=duration", url])
        .output()
        .unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

fn until<T>(what: &str, seconds: u64, d: &DaemonProc, mut f: impl FnMut() -> Option<T>) -> T {
    until_within(Duration::from_secs(seconds), what, || {
        f().ok_or_else(|| fs::read_to_string(d.home.join("daemon.log")).unwrap_or_default())
    })
}

fn play(d: &DaemonProc, path: &str, more: &[&str]) -> Value {
    let (code, r) = d.cli(&[&["play", path], more].concat());
    assert_eq!(code, 0, "{r}");
    r
}

/// The stored records of derivatives, with their sizes.
fn stored(w: &World) -> Vec<(PathBuf, u64)> {
    fn walk(dir: &Path, all: &mut Vec<(PathBuf, u64)>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, all);
            } else if s(&p).contains("/derivatives/") {
                all.push((p, e.metadata().map_or(0, |m| m.len())));
            }
        }
    }
    let mut all = Vec::new();
    walk(&w.target, &mut all);
    all
}

fn large(w: &World) -> Vec<PathBuf> {
    stored(w)
        .into_iter()
        .filter(|(_, n)| *n > 1 << 20)
        .map(|(p, _)| p)
        .collect()
}

/// What lies in the scratch folder of a device.
fn scratch(home: &Path) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for e in fs::read_dir(home).into_iter().flatten().flatten() {
        let p = e.path();
        if e.file_name() == "scratch" {
            all.extend(fs::read_dir(&p).unwrap().flatten().map(|e| e.path()));
        } else if p.is_dir() {
            all.extend(scratch(&p));
        }
    }
    all
}

struct Setup {
    w: World,
    owner: DaemonProc,
    bin: PathBuf,
}

fn setup(owner_env: &[(&str, &str)]) -> Option<Setup> {
    if !Path::new("/usr/bin/bwrap").exists() || !Path::new("/usr/bin/ffmpeg").exists() {
        skip("bubblewrap or FFmpeg is missing");
        return None;
    }
    let Some(w) = World::configured("", "job_lease_seconds = 3\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return None;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let dir = w.dir.path();
    fs::write(dir.join("token"), w.idp.token("owner")).unwrap();
    fs::write(dir.join("pass"), "streaming passphrase\n").unwrap();
    let owner = DaemonProc::spawn_with(&bin, &dir.join("owner"), "", &[], owner_env);
    let (code, r) = owner.cli(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&dir.join("token")),
        "--passphrase-file",
        &s(&dir.join("pass")),
        "--kit-out",
        &s(&dir.join("kit")),
        "--label",
        "desktop",
    ]);
    assert_eq!(code, 0, "{r}");
    Some(Setup { w, owner, bin })
}

#[test]
fn a_worker_makes_a_copy_that_plays_until_it_is_revoked() {
    let Some(Setup { w, owner, bin }) = setup(&[("DRIVE_MEDIA", "off")]) else {
        return;
    };
    let dir = w.dir.path().to_path_buf();
    let clip = dir.join("clip.mov");
    video(
        &clip,
        "1920x1080",
        "26",
        &["-c:v", "libx264", "-preset", "ultrafast", "-b:v", "9M"],
    );
    let original = fs::read(&clip).unwrap();
    assert_eq!(owner.cli(&["upload", &s(&clip), "/", "--wait"]).0, 0);
    // No worker yet: the original plays and says so.
    let r = play(&owner, "/clip.mov", &[]);
    assert_eq!(
        (&r["playing"], &r["copy"]),
        (&"original".into(), &"none".into()),
        "{r}"
    );

    let mut worker = DaemonProc::spawn_with(&bin, &dir.join("worker"), "", &["--worker"], &[]);
    // A slow line up, so that it can be stopped between two pieces.
    let (code, r) = worker.cli(&["limit", "--upload", "1M"]);
    assert_eq!(code, 0, "{r}");
    let (code, asked) = worker.cli(&[
        "pair",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&dir.join("token")),
        "--passphrase-file",
        &s(&dir.join("pass")),
        "--label",
        "worker",
        "--capabilities",
        "read,derive",
    ]);
    assert_eq!(code, 0, "{asked}");
    let (code, r) = owner.cli(&[
        "approve",
        asked["request"].as_str().unwrap(),
        "--code",
        asked["fingerprint"].as_str().unwrap(),
        "--label",
        "worker",
        "--capabilities",
        "read,derive",
    ]);
    assert_eq!(code, 0, "{r}");
    let (code, r) = worker.cli(&["pair-wait", "--timeout", "30"]);
    assert_eq!(code, 0, "{r}");
    until("the first piece", 90, &worker, || {
        (!large(&w).is_empty()).then_some(())
    });
    // The worker stays usable while it works.
    let asked_at = Instant::now();
    assert_eq!(worker.cli(&["ls", "/"]).0, 0);
    assert!(asked_at.elapsed() < Duration::from_secs(2));
    worker.child.kill().unwrap();
    worker.child.wait().unwrap();
    assert!(!scratch(&worker.home).is_empty());
    let first = large(&w);
    assert_eq!(
        play(&owner, "/clip.mov", &[])["copy"],
        "none",
        "half a copy is none"
    );

    // Started again without the limit it makes the copy from the start,
    // and the pieces of the attempt that died are gone.
    let worker = DaemonProc::spawn_with(&bin, &dir.join("worker"), "", &["--worker"], &[]);
    assert!(
        scratch(&worker.home).is_empty(),
        "plaintext stayed after a crash"
    );
    assert_eq!(worker.cli(&["limit", "--upload", "none"]).0, 0);
    assert_eq!(
        worker
            .cli(&["unlock", "--passphrase-file", &s(&dir.join("pass"))])
            .0,
        0
    );
    let r = until("the copy", 120, &worker, || {
        let r = play(&owner, "/clip.mov", &[]);
        (r["playing"] == "copy").then_some(r)
    });
    assert_eq!(
        (r["width"].as_u64(), r["height"].as_u64()),
        (Some(1280), Some(720)),
        "{r}"
    );
    let size = r["size"].as_u64().unwrap() as usize;
    assert!(
        size > 4 << 20 && size * 2 < original.len(),
        "{size} of {}",
        original.len()
    );
    let pieces = until("the sweep", 60, &worker, || {
        let now = large(&w);
        (!first.iter().any(|p| now.contains(p))).then_some(now)
    });
    assert!(pieces.len() >= size >> 21 && pieces.len() <= (size >> 21) + 2);

    // It plays, and every range is the same bytes as the whole.
    let url = r["url"].as_str().unwrap();
    let (head, whole) = get(url, None);
    assert!(
        head.starts_with("HTTP/1.1 200") && whole.len() == size,
        "{head}"
    );
    let mib2 = 2 << 20;
    for (a, b) in [
        (0, 99),
        (mib2 - 9, mib2 + 9),
        (100, 2 * mib2 + 5),
        (size - 7, size - 1),
    ] {
        let (head, body) = get(url, Some(&format!("bytes={a}-{b}")));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert!(body == whole[a..=b], "range {a}-{b}");
    }
    let p = probe(url);
    let length: f64 = p["format"]["duration"].as_str().unwrap().parse().unwrap();
    assert!((length - 26.).abs() < 0.5, "{p}");
    assert_eq!(p["streams"][0]["codec_name"], "h264");
    assert_eq!(p["streams"][1]["codec_name"], "aac");
    let frame = dir.join("frame.png");
    let st = Command::new("/usr/bin/ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-y",
            "-ss",
            "19",
            "-i",
            url,
            "-frames:v",
            "1",
        ])
        .arg(&frame)
        .status()
        .unwrap();
    assert!(st.success() && frame.exists());
    // The copy for a slow connection is another one, much smaller.
    let r = until("the low copy", 60, &worker, || {
        let r = play(&owner, "/clip.mov", &["--low"]);
        (r["low"] == true).then_some(r)
    });
    assert_eq!(
        (r["width"].as_u64(), r["height"].as_u64()),
        (Some(640), Some(360)),
        "{r}"
    );
    let low = r["size"].as_u64().unwrap() as usize;
    assert!(low * 2 < size, "{low} of {size}");
    let p = probe(r["url"].as_str().unwrap());
    assert_eq!(p["streams"][0]["width"], 640, "{p}");
    // Its pieces took nothing from the other copy.
    assert_eq!(play(&owner, "/clip.mov", &[])["low"], false);
    // The original stays one choice away, bit for bit.
    let r = play(&owner, "/clip.mov", &["--original"]);
    assert_eq!(
        (&r["playing"], &r["copy"]),
        (&"original".into(), &"ready".into()),
        "{r}"
    );
    assert!(get(r["url"].as_str().unwrap(), None).1 == original);
    assert!(!contains(&every_stored_byte(&w.target), &whole[4096..4160]));

    // A damaged piece is never served; what comes before it is.
    let r = play(&owner, "/clip.mov", &[]);
    let url = r["url"].as_str().unwrap();
    let mut kept = Vec::new();
    for p in &pieces {
        let good = fs::read(p).unwrap();
        let mut bad = good.clone();
        let middle = bad.len() / 2;
        bad[middle] ^= 1;
        let mut perms = fs::metadata(p).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(p, perms).unwrap();
        fs::write(p, bad).unwrap();
        kept.push((p, good));
    }
    assert!(get(url, None).1.is_empty(), "damaged bytes were served");
    for (p, good) in kept {
        fs::write(p, good).unwrap();
    }
    assert!(get(url, None).1 == whole);

    // Once its worker is revoked the copy never plays again.
    let (_, devices) = owner.cli(&["devices"]);
    let id = devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["label"] == "worker")
        .unwrap()["device"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(owner.cli(&["revoke", &id, "--yes"]).0, 0);
    for how in [&[][..], &["--low"]] {
        let r = play(&owner, "/clip.mov", how);
        assert_eq!(
            (&r["playing"], &r["copy"]),
            (&"original".into(), &"none".into()),
            "{r}"
        );
    }

    // A purge takes the derivatives with it.
    assert!(!stored(&w).is_empty());
    assert_eq!(owner.cli(&["purge", "/clip.mov", "--live", "--yes"]).0, 0);
    let (code, r) = owner.cli(&["gc", "plan"]);
    assert_eq!(code, 0, "{r}");
    assert!(stored(&w).is_empty(), "{:?}", stored(&w));
}

#[test]
fn the_uploading_device_makes_its_own_copies() {
    let Some(Setup { w, owner, .. }) = setup(&[]) else {
        return;
    };
    let dir = w.dir.path().to_path_buf();
    // Already small and in a form that every player reads.
    let small = dir.join("small.mp4");
    video(
        &small,
        "480x270",
        "4",
        &[
            "-c:v", "libx264", "-b:v", "700k", "-maxrate", "900k", "-bufsize", "1M",
        ],
    );
    // Only its container does not suit players.
    let boxed = dir.join("boxed.mkv");
    video(
        &boxed,
        "480x270",
        "4",
        &[
            "-c:v", "libx264", "-b:v", "700k", "-maxrate", "900k", "-bufsize", "1M",
        ],
    );
    // A tall picture with a high dynamic range in a codec that many
    // browsers lack.
    let tall = dir.join("tall.mp4");
    video(
        &tall,
        "1080x1920",
        "3",
        &[
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            "log-level=none",
            "-pix_fmt",
            "yuv420p10le",
            "-color_primaries",
            "bt2020",
            "-color_trc",
            "arib-std-b67",
            "-colorspace",
            "bt2020nc",
        ],
    );
    for f in [&small, &boxed, &tall] {
        let (code, r) = owner.cli(&["upload", &s(f), "/", "--wait"]);
        assert_eq!(code, 0, "{r}");
    }
    for how in [&[][..], &["--low"]] {
        until("the word on the small one", 60, &owner, || {
            (play(&owner, "/small.mp4", how)["copy"] == "not-needed").then_some(())
        });
    }
    for (path, size) in [("/boxed.mkv", (480, 270)), ("/tall.mp4", (720, 1280))] {
        let r = until(path, 60, &owner, || {
            let r = play(&owner, path, &[]);
            (r["playing"] == "copy").then_some(r)
        });
        let p = probe(r["url"].as_str().unwrap());
        let v = &p["streams"][0];
        assert_eq!(v["codec_name"], "h264", "{p}");
        assert_eq!(
            (v["width"].as_u64(), v["height"].as_u64()),
            (Some(size.0), Some(size.1)),
            "{p}"
        );
    }
    // The work leaves no plaintext on this computer. The copies for a slow
    // connection and the scrub sheets come after the copies that played.
    until("an empty scratch folder", 180, &owner, || {
        scratch(&owner.home).is_empty().then_some(())
    });
}

/// A graphics chip that fails, or that makes something else than the plan,
/// costs nothing: the software makes the copy in the same job. One that works
/// makes a copy of the same measures.
#[test]
fn a_graphics_chip_never_changes_what_is_shown() {
    for (chip, used) in [("broken", Some(0)), ("wrong", Some(0)), ("", None)] {
        let Some(Setup { w, owner, .. }) = setup(&[("DRIVE_TEST_ENCODER", chip)]) else {
            return;
        };
        let clip = w.dir.path().join("clip.mov");
        video(
            &clip,
            "1920x1080",
            "5",
            &["-c:v", "libx264", "-preset", "ultrafast", "-b:v", "9M"],
        );
        assert_eq!(owner.cli(&["upload", &s(&clip), "/", "--wait"]).0, 0);
        for (how, width) in [(&[][..], 1280), (&["--low"], 640)] {
            let r = until("the copy", 60, &owner, || {
                let r = play(&owner, "/clip.mov", how);
                (r["width"] == width).then_some(r)
            });
            let p = probe(r["url"].as_str().unwrap());
            let length: f64 = p["format"]["duration"].as_str().unwrap().parse().unwrap();
            assert!((length - 5.).abs() < 0.3, "{chip}: {p}");
            assert_eq!(p["streams"][0]["codec_name"], "h264", "{chip}: {p}");
            assert_eq!(p["streams"][0]["width"], width, "{chip}: {p}");
        }
        let made = owner.noted("chip");
        match used {
            Some(n) => assert_eq!(made, n, "{chip}"),
            None => println!("a graphics chip made {made} of 2 copies"),
        }
        if chip == "broken" {
            // The job counts as one attempt that worked.
            let log = fs::read_to_string(owner.home.join("daemon.log")).unwrap_or_default();
            assert!(!log.contains("failed: "), "{log}");
        }
    }
}

/// Videos from before streaming copies, or uploaded by a browser: one
/// command on a desktop makes what is missing, and more jobs of others than
/// one page holds never hide its own.
#[test]
fn a_desktop_catches_up_on_request() {
    let Some(Setup { w, owner, bin }) = setup(&[("DRIVE_MEDIA", "off")]) else {
        return;
    };
    let dir = w.dir.path().to_path_buf();
    let small = [
        "-c:v", "libx264", "-b:v", "700k", "-maxrate", "900k", "-bufsize", "1M",
    ];
    // More jobs than one page, all of a device that can do none of them.
    let pictures = dir.join("pictures");
    fs::create_dir(&pictures).unwrap();
    for i in 0..52 {
        let p = pictures.join(format!("{i}.ppm"));
        fs::write(&p, format!("P3 1 1 255 {i} 0 0\n")).unwrap();
        let to = pictures.join(format!("{i}.png"));
        let st = Command::new("/usr/bin/ffmpeg")
            .args(["-loglevel", "error", "-i", &s(&p), &s(&to)])
            .status()
            .unwrap();
        assert!(st.success());
        assert_eq!(owner.cli(&["upload", &s(&to), "/"]).0, 0);
    }
    let old = dir.join("old.mkv");
    video(&old, "480x270", "3", &small);
    assert_eq!(owner.cli(&["upload", &s(&old), "/", "--wait"]).0, 0);
    until("every upload", 120, &owner, || {
        let (_, r) = owner.cli(&["ls", "/"]);
        (r["entries"].as_array().unwrap().len() == 53).then_some(())
    });

    let second = DaemonProc::spawn_with(&bin, &dir.join("second"), "", &[], &[]);
    let (code, asked) = second.cli(&[
        "pair",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&dir.join("token")),
        "--passphrase-file",
        &s(&dir.join("pass")),
        "--label",
        "second",
        "--capabilities",
        "read,contribute,derive",
    ]);
    assert_eq!(code, 0, "{asked}");
    let (code, r) = owner.cli(&[
        "approve",
        asked["request"].as_str().unwrap(),
        "--code",
        asked["fingerprint"].as_str().unwrap(),
        "--label",
        "second",
        "--capabilities",
        "read,contribute,derive",
    ]);
    assert_eq!(code, 0, "{r}");
    assert_eq!(second.cli(&["pair-wait", "--timeout", "30"]).0, 0);

    // Its own video, behind the jobs of the other device.
    let own = dir.join("own.mkv");
    video(&own, "480x270", "3", &small);
    let (code, r) = second.cli(&["upload", &s(&own), "/", "--wait"]);
    assert_eq!(code, 0, "{r}");
    until("its own copy", 60, &second, || {
        (play(&second, "/own.mkv", &["--low"])["low"] == true).then_some(())
    });
    // It does the work of the other device only when asked.
    assert_eq!(play(&second, "/old.mkv", &[])["copy"], "none");
    let (code, r) = second.cli(&["make-previews"]);
    assert_eq!(code, 0, "{r}");
    // Of its own video the still pictures, the scrub sheet and both copies are
    // ready. The other one waits for a sheet, too.
    assert_eq!(
        (&r["pictures"], &r["videos"], &r["ready"], &r["waiting"]),
        (&52.into(), &2.into(), &4.into(), &56.into()),
        "{r}"
    );
    // The pictures that wait come first, one at a time; a busy computer
    // needs some minutes for them.
    until("the old copy", 480, &second, || {
        // The former name of the command still works.
        let (_, r) = second.cli(&["streaming-copies"]);
        (r["ready"] == 60).then_some(())
    });
    assert_eq!(play(&second, "/old.mkv", &[])["playing"], "copy");
}
