//! Derivatives with the worker absent, slow, present and revoked
//! (ProcessingJobs, HeadlessClient, acceptance scenario R13). A client
//! without decoders uploads an image and a video: the uploads complete at
//! once and their previews are pending. A slow worker loses its lease and
//! its late result is discarded; a paired worker with read and derive makes
//! the previews, which the owner shows after its own check. Once the worker
//! is revoked its derivatives are never shown again, and uploads still
//! complete. Needs DRIVE_TEST_DATABASE_URL, bubblewrap and FFmpeg.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use common::*;
use serde_json::json;

fn s(p: &Path) -> String {
    p.display().to_string()
}

fn ffmpeg(args: &[&str]) {
    let st = Command::new("/usr/bin/ffmpeg")
        .args(["-loglevel", "error", "-y"])
        .args(args)
        .status()
        .unwrap();
    assert!(st.success());
}

fn wait_preview(
    d: &DaemonProc,
    path: &str,
    role: &str,
    out: &Path,
    want: &str,
) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        // An existing file is never written over.
        let _ = fs::remove_file(out);
        let (code, r) = d.cli(&["preview", path, "--role", role, "--out", &s(out)]);
        assert_eq!(code, 0, "{r}");
        if r["state"] == want {
            return r;
        }
        if Instant::now() > deadline {
            let mut logs = String::new();
            for e in fs::read_dir(d.home.parent().unwrap()).unwrap().flatten() {
                if let Ok(t) = fs::read_to_string(e.path().join("daemon.log")) {
                    logs += &format!("--- {}\n{t}\n", e.path().display());
                }
            }
            panic!("the {role} of {path} never became {want}: {r}\n{logs}");
        }
        lasts(Duration::from_millis(250));
    }
}

#[test]
fn derivatives_with_the_worker_absent_slow_present_and_revoked() {
    if !Path::new("/usr/bin/bwrap").exists() || !Path::new("/usr/bin/ffmpeg").exists() {
        skip("bubblewrap or FFmpeg is missing");
        return;
    }
    let Some(w) = World::configured("", "job_lease_seconds = 3\n") else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let token = w.dir.path().join("token");
    let pass = w.dir.path().join("passphrase");
    let kit = w.dir.path().join("vault.kit");
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "media passphrase\n").unwrap();
    let media = w.dir.path().join("media");
    fs::create_dir_all(&media).unwrap();
    let photo = media.join("photo.png");
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=1920x1080:rate=1",
        "-frames:v",
        "1",
        &s(&photo),
    ]);
    let clip = media.join("clip.mp4");
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=640x360:rate=25",
        "-t",
        "2",
        "-pix_fmt",
        "yuv420p",
        &s(&clip),
    ]);

    // The owner has no decoders, as a browser without them: its uploads
    // create jobs.
    let owner = DaemonProc::spawn_with(
        &bin,
        &w.dir.path().join("owner"),
        "",
        &[],
        &[("DRIVE_MEDIA", "off")],
    );
    let (code, r) = owner.cli(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--kit-out",
        &s(&kit),
        "--label",
        "desktop",
    ]);
    assert_eq!(code, 0, "{r}");
    assert_eq!(owner.cli(&["upload", &s(&photo), "/", "--wait"]).0, 0);
    assert_eq!(owner.cli(&["upload", &s(&clip), "/", "--wait"]).0, 0);

    // Worker absent: the uploads are complete and the previews pending.
    let thumb = w.dir.path().join("thumb.jpg");
    let (_, r) = owner.cli(&["preview", "/photo.png", "--out", &s(&thumb)]);
    assert_eq!(r["state"], "pending", "{r}");
    assert!(!thumb.exists());

    // Two headless clients, paired with read and derive only. The slow
    // one holds each lease longer than the lease lasts.
    let pair = |name: &str, envs: &[(&str, &str)]| -> (DaemonProc, String) {
        let d = DaemonProc::spawn_with(&bin, &w.dir.path().join(name), "", &["--worker"], envs);
        let (code, asked) = d.cli(&[
            "pair",
            "--service",
            &w.service.url,
            "--token-file",
            &s(&token),
            "--passphrase-file",
            &s(&pass),
            "--label",
            name,
            "--capabilities",
            "read,derive",
        ]);
        assert_eq!(code, 0, "{asked}");
        let request = asked["request"].as_str().unwrap().to_string();
        let code_shown = asked["fingerprint"].as_str().unwrap().to_string();
        let (code, r) = owner.cli(&[
            "approve",
            &request,
            "--code",
            &code_shown,
            "--label",
            name,
            "--capabilities",
            "read,derive",
        ]);
        assert_eq!(code, 0, "{r}");
        let (code, r) = d.cli(&["pair-wait", "--timeout", "30"]);
        assert_eq!(code, 0, "{r}");
        let (_, devices) = owner.cli(&["devices"]);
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
    };
    let (slow, slow_id) = pair("slow-worker", &[("DRIVE_WORKER_DELAY_MS", "6000")]);
    // The slow worker claims a job; a fast one takes it after the lease
    // expires, and the slow result is discarded.
    until("the slow worker has a job", || slow.noted("take") > 0);
    let (fast, fast_id) = pair("fast-worker", &[]);
    let ready = wait_preview(&owner, "/photo.png", "thumbnail", &thumb, "ready");
    let bytes = fs::read(&thumb).unwrap();
    assert_eq!(&bytes[..2], &[0xff, 0xd8], "a JPEG thumbnail");
    assert!(ready["width"].as_u64().unwrap() <= 320 && ready["height"].as_u64().unwrap() <= 320);
    assert_eq!(
        ready["width"].as_u64(),
        Some(320),
        "the longer edge, without upscaling"
    );
    let poster = w.dir.path().join("poster.jpg");
    let p = wait_preview(&owner, "/clip.mp4", "poster", &poster, "ready");
    assert_eq!(p["width"].as_u64(), Some(640), "{p}");
    let placeholder = w.dir.path().join("placeholder.jpg");
    let ph = wait_preview(&owner, "/photo.png", "placeholder", &placeholder, "ready");
    assert!(ph["width"].as_u64().unwrap() <= 32);
    // Both jobs ended with exactly one result each: whoever made them, the
    // slow worker never published after losing its lease.
    until("the slow worker gave up its job", || {
        slow.noted("work") == slow.noted("take")
    });
    let r = wait_preview(&owner, "/photo.png", "thumbnail", &thumb, "ready");
    let signer = r["signer"].as_str().unwrap().to_string();
    assert!(signer == fast_id || signer == slow_id);

    // The scrub sheet comes from a job of its own.
    let sheet = w.dir.path().join("sheet.jpg");
    let sc = wait_preview(&owner, "/clip.mp4", "scrub", &sheet, "ready");
    assert_eq!(sc["sheet"]["pictures"], 2, "{sc}");
    assert_eq!(sc["sheet"]["stepMs"], 1000, "{sc}");
    assert_eq!(&fs::read(&sheet).unwrap()[..2], &[0xff, 0xd8]);
    let sheet_signer = sc["signer"].as_str().unwrap().to_string();

    // Revoking the worker that made it: its derivatives are never shown
    // again, and a new upload still completes.
    let _ = fs::remove_file(&poster);
    let (_, r) = owner.cli(&[
        "preview",
        "/clip.mp4",
        "--role",
        "poster",
        "--out",
        &s(&poster),
    ]);
    let poster_signer = r["signer"].as_str().unwrap().to_string();
    // Stop the other worker first, so that nothing remakes the previews
    // before the check.
    let name = if signer == fast_id {
        "slow-worker"
    } else {
        "fast-worker"
    };
    let (other, other_id) = if signer == fast_id {
        (slow, slow_id)
    } else {
        (fast, fast_id)
    };
    drop(other);
    assert_eq!(owner.cli(&["revoke", &signer, "--yes"]).0, 0);
    let (_, r) = owner.cli(&["preview", "/photo.png", "--out", &s(&thumb)]);
    assert_eq!(
        r["state"], "pending",
        "a revoked worker's thumbnail is still shown: {r}"
    );
    if sheet_signer == signer {
        let (_, r) = owner.cli(&[
            "preview",
            "/clip.mp4",
            "--role",
            "scrub",
            "--out",
            &s(&sheet),
        ]);
        assert_eq!(r["state"], "pending", "{r}");
    }
    if poster_signer == signer {
        let (_, r) = owner.cli(&[
            "preview",
            "/clip.mp4",
            "--role",
            "poster",
            "--out",
            &s(&poster),
        ]);
        assert_eq!(r["state"], "pending", "{r}");
    }
    let later = media.join("later.png");
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=800x600:rate=1",
        "-frames:v",
        "1",
        &s(&later),
    ]);
    assert_eq!(
        owner.cli(&["upload", &s(&later), "/", "--wait"]).0,
        0,
        "uploads never depend on a worker"
    );
    // The worker that is left comes back and makes the new previews, and
    // remakes those of the revoked worker; the revoked one gets no work.
    let back = DaemonProc::spawn_with(&bin, &w.dir.path().join(name), "", &["--worker"], &[]);
    assert_eq!(back.cli(&["unlock", "--passphrase-file", &s(&pass)]).0, 0);
    let r = wait_preview(&owner, "/later.png", "thumbnail", &thumb, "ready");
    assert_eq!(r["signer"].as_str().unwrap(), other_id, "{r}");
    let r = wait_preview(&owner, "/photo.png", "thumbnail", &thumb, "ready");
    assert_eq!(r["signer"].as_str().unwrap(), other_id, "{r}");
}

#[test]
fn the_uploading_client_makes_its_own_previews() {
    if !Path::new("/usr/bin/bwrap").exists() || !Path::new("/usr/bin/ffmpeg").exists() {
        skip("bubblewrap or FFmpeg is missing");
        return;
    }
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let token = w.dir.path().join("token");
    let pass = w.dir.path().join("passphrase");
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "media passphrase\n").unwrap();
    let d = DaemonProc::spawn(&bin, &w.dir.path().join("owner"), "");
    let (code, r) = d.cli(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--kit-out",
        &s(&w.dir.path().join("kit")),
        "--label",
        "desktop",
    ]);
    assert_eq!(code, 0, "{r}");
    let photo = w.dir.path().join("tall.png");
    ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=600x2400:rate=1",
        "-frames:v",
        "1",
        &s(&photo),
    ]);
    assert_eq!(d.cli(&["upload", &s(&photo), "/", "--wait"]).0, 0);
    let preview = w.dir.path().join("preview.jpg");
    let r = wait_preview(&d, "/tall.png", "preview", &preview, "ready");
    assert_eq!(r["height"].as_u64(), Some(1600), "{r}");
    assert_eq!(r["width"].as_u64(), Some(400), "{r}");
    // A picture that is there stays, and so does a file beside it.
    let (mine, beside) = (w.dir.path().join("pic.jpg"), w.dir.path().join("pic.tmp"));
    fs::write(&mine, "mine").unwrap();
    fs::write(&beside, "beside").unwrap();
    let (code, r) = d.cli(&[
        "preview",
        "/tall.png",
        "--role",
        "preview",
        "--out",
        &s(&mine),
    ]);
    assert_ne!(code, 0, "{r}");
    assert!(r["error"].as_str().unwrap().contains("exists"), "{r}");
    assert_eq!(fs::read(&mine).unwrap(), b"mine");
    assert_eq!(fs::read(&beside).unwrap(), b"beside");
    // No plaintext and no derivative in the clear reached storage.
    let stored = every_stored_byte(&w.target);
    assert!(!contains(&stored, &fs::read(&preview).unwrap()[..64]));
}

/// The outer form of a TIFF: its header and one directory with the tag of
/// the orientation.
fn tiff(orientation: u8) -> Vec<u8> {
    let mut t = b"II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    t.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
    t
}

#[test]
fn a_raw_file_shows_the_picture_that_the_camera_put_inside() {
    if !Path::new("/usr/bin/bwrap").exists() || !Path::new("/usr/bin/ffmpeg").exists() {
        skip("bubblewrap or FFmpeg is missing");
        return;
    }
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let desk = Desk::new(&w);
    let jpeg = |size: &str| {
        let f = w.dir.path().join("frame.jpg");
        let source = format!("testsrc=size={size}:rate=1");
        ffmpeg(&["-f", "lavfi", "-i", &source, "-frames:v", "1", &s(&f)]);
        fs::read(f).unwrap()
    };
    let (small, large) = (jpeg("160x120"), jpeg("1200x800"));
    // Noise as from a sensor, with bytes that look like the start of a JPEG.
    let sensor = [
        sample(200_000, "sensor"),
        vec![0xff, 0xd8, 0xff, 0xc3, 0, 9],
    ]
    .concat();
    let boxes = b"\0\0\0\x18ftypcrx \0\0\0\x01crx isom\0\0\0\x2aCMT1";
    let files = [
        (
            "turned.DNG",
            [&tiff(6)[..], &small, &large, &sensor].concat(),
        ),
        (
            "photo.cr3",
            [&boxes[..], &tiff(1), &small, &sensor, &large].concat(),
        ),
        ("empty.nef", [&tiff(1)[..], &sensor].concat()),
    ];
    for (name, bytes) in &files {
        desk.ok(&["upload", &desk.file(name, bytes), "/", "--wait"]);
    }
    let out = w.dir.path().join("preview.jpg");
    let size = |r: &serde_json::Value| (r["width"].as_u64(), r["height"].as_u64());
    let r = wait_preview(&desk.d, "/turned.DNG", "preview", &out, "ready");
    assert_eq!(size(&r), (Some(800), Some(1200)), "{r}");
    let r = wait_preview(&desk.d, "/photo.cr3", "thumbnail", &out, "ready");
    assert_eq!(size(&r), (Some(320), Some(213)), "{r}");
    let r = wait_preview(&desk.d, "/empty.nef", "thumbnail", &out, "none");
    assert!(r["reason"].as_str().unwrap().contains("no picture"), "{r}");
    assert_eq!(query(&w, "SELECT count(*) FROM jobs"), "0");
}

/// A PDF of one page, red above and white below, or cut short.
fn red_pdf(whole: bool) -> Vec<u8> {
    let content = "1 0 0 rg 0 400 600 400 re f";
    let mut out = String::from("%PDF-1.7\n");
    let mut at = Vec::new();
    for o in [
        "1 0 obj\n<</Type/Catalog/Pages 2 0 R>>\nendobj\n".to_string(),
        "2 0 obj\n<</Type/Pages/Kids[3 0 R]/Count 1>>\nendobj\n".into(),
        "3 0 obj\n<</Type/Page/Parent 2 0 R/MediaBox[0 0 600 800]/Contents 4 0 R>>\nendobj\n"
            .into(),
        format!(
            "4 0 obj\n<</Length {}>>stream\n{content}\nendstream\nendobj\n",
            content.len()
        ),
    ] {
        at.push(out.len());
        out += &o;
    }
    let start = out.len();
    out += "xref\n0 5\n0000000000 65535 f \n";
    for a in at {
        out += &format!("{a:010} 00000 n \n");
    }
    out += &format!("trailer\n<</Size 5/Root 1 0 R>>\nstartxref\n{start}\n%%EOF\n");
    if !whole {
        out.truncate(60);
    }
    out.into_bytes()
}

#[test]
fn a_pdf_shows_its_first_page_where_poppler_is_installed() {
    if ["/usr/bin/bwrap", "/usr/bin/ffmpeg", "/usr/bin/pdftoppm"]
        .iter()
        .any(|p| !Path::new(p).exists())
    {
        skip("bubblewrap, FFmpeg or pdftoppm is missing");
        return;
    }
    let Some(w) = World::new() else {
        skip("DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    // A computer without Poppler says what is missing, and leaves the job.
    let mut desk = Desk::with(&w, &[("DRIVE_NO_PDFTOPPM", "1")]);
    desk.ok(&[
        "upload",
        &desk.file("early.PDF", &red_pdf(true)),
        "/",
        "--wait",
    ]);
    let out = w.dir.path().join("preview.jpg");
    let r = wait_preview(&desk.d, "/early.PDF", "preview", &out, "none");
    assert_eq!(r["missing"], "poppler-utils", "{r}");
    let r = desk.ok(&["make-previews"]);
    assert_eq!((&r["needPoppler"], &r["pictures"]), (&json!(1), &json!(0)));
    let waiting = "SELECT count(*) FROM jobs WHERE state = 'open'";
    until("the waiting job", || query(&w, waiting) == "1");
    desk.d.restart("");
    desk.unlock();
    // With it the waiting job is done here.
    let r = desk.ok(&["make-previews"]);
    assert_eq!((&r["needPoppler"], &r["pictures"]), (&json!(0), &json!(1)));
    let r = wait_preview(&desk.d, "/early.PDF", "preview", &out, "ready");
    assert_eq!((&r["width"], &r["height"]), (&json!(1200), &json!(1600)));
    let shown = fs::read(&out).unwrap();

    desk.ok(&[
        "upload",
        &desk.file("late.pdf", &red_pdf(true)),
        "/",
        "--wait",
    ]);
    let r = wait_preview(&desk.d, "/late.pdf", "thumbnail", &out, "ready");
    assert_eq!((&r["width"], &r["height"]), (&json!(240), &json!(320)));
    desk.ok(&[
        "upload",
        &desk.file("broken.pdf", &red_pdf(false)),
        "/",
        "--wait",
    ]);
    let r = wait_preview(&desk.d, "/broken.pdf", "preview", &out, "none");
    assert!(
        r["reason"].as_str().unwrap().contains("cannot be drawn"),
        "{r}"
    );
    assert!(r["missing"].is_null(), "{r}");
    // Neither the file nor its picture is in the clear in storage, and no
    // plaintext stays on this computer.
    let stored = every_stored_byte(&w.target);
    assert!(!contains(&stored, &shown[..64]));
    assert!(!contains(&stored, b"%PDF-1.7"));
    assert_eq!(
        fs::read_dir(desk.d.home.join("state/scratch")).map_or(0, |d| d.count()),
        0
    );
}
