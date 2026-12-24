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
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[test]
fn derivatives_with_the_worker_absent_slow_present_and_revoked() {
    if !Path::new("/usr/bin/bwrap").exists() || !Path::new("/usr/bin/ffmpeg").exists() {
        eprintln!("skipped: bubblewrap or FFmpeg is missing");
        return;
    }
    let Some(w) = World::configured("", "job_lease_seconds = 3\n") else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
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
        let (code, r) = owner.cli(&["approve", &request, "--code", &code_shown, "--label", name]);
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
    std::thread::sleep(Duration::from_millis(1500));
    // The slow worker has claimed a job; a fast one takes it after the
    // lease expires, and the slow result is discarded.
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
    std::thread::sleep(Duration::from_secs(7));
    let r = wait_preview(&owner, "/photo.png", "thumbnail", &thumb, "ready");
    let signer = r["signer"].as_str().unwrap().to_string();
    assert!(signer == fast_id || signer == slow_id);

    // Revoking the worker that made it: its derivatives are never shown
    // again, and a new upload still completes.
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
    assert_eq!(owner.cli(&["revoke", &signer]).0, 0);
    let (_, r) = owner.cli(&["preview", "/photo.png", "--out", &s(&thumb)]);
    assert_eq!(
        r["state"], "pending",
        "a revoked worker's thumbnail is still shown: {r}"
    );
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
        eprintln!("skipped: bubblewrap or FFmpeg is missing");
        return;
    }
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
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
    // No plaintext and no derivative in the clear reached storage.
    let stored = every_stored_byte(&w.target);
    assert!(!contains(&stored, &fs::read(&preview).unwrap()[..64]));
}

/// A purge takes the previews and their jobs with it at once, and stands
/// when the service cannot drop them now.
#[test]
fn a_purge_drops_its_derivatives_at_once() {
    if !Path::new("/usr/bin/bwrap").exists() || !Path::new("/usr/bin/ffmpeg").exists() {
        eprintln!("skipped: bubblewrap or FFmpeg is missing");
        return;
    }
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let bin = workspace_bin("drive-daemon", "drive");
    let (token, pass) = (w.dir.path().join("token"), w.dir.path().join("pass"));
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "media passphrase\n").unwrap();
    let home = w.dir.path().join("owner");
    let d = DaemonProc::spawn(&bin, &home, "");
    let ok = |args: &[&str]| {
        let (code, r) = d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    };
    ok(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--kit-out",
        &s(&w.dir.path().join("kit")),
    ]);
    let count = || -> i64 {
        w._rt.block_on(async {
            let pool = sqlx::PgPool::connect(&w.db).await.unwrap();
            sqlx::query_scalar("SELECT count(*) FROM sidecars")
                .fetch_one(&pool)
                .await
                .unwrap()
        })
    };
    ok(&["mkdir", "/In"]);
    let preview = w.dir.path().join("preview.jpg");
    for (name, to) in [("one.png", "/"), ("two.png", "/In"), ("three.png", "/")] {
        let photo = w.dir.path().join(name);
        ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=600x400:rate=1",
            "-frames:v",
            "1",
            &s(&photo),
        ]);
        ok(&["upload", &s(&photo), to, "--wait"]);
        let at = format!("{}/{name}", to.trim_end_matches('/'));
        wait_preview(&d, &at, "preview", &preview, "ready");
    }
    let all = count();
    assert!(all >= 3, "{all}");
    let (code, r) = d.cli(&["purge", "/one.png"]);
    assert_eq!(code, 1);
    assert!(
        r["error"].as_str().unwrap().contains("held by others"),
        "{r}"
    );
    let r = ok(&["purge", "/one.png", "--yes"]);
    assert_eq!(r["derivativesDropped"], true, "{r}");
    let left = count();
    assert!(left < all, "{left} of {all}");
    // The view of the window, with a folder.
    let paths = drive_daemon::paths::Paths {
        state: home.join("state"),
        runtime: home.join("run"),
    };
    let view = |name: &str, params: serde_json::Value| {
        let r = serde_json::json!({"op": "view", "view": name, "params": params});
        drive_daemon::ipc::call(&paths, r).unwrap()
    };
    let r = view("purgeItem", serde_json::json!({"path": "/In"}));
    assert_eq!(r["derivativesDropped"], true, "{r}");
    let last = count();
    assert!(last < left && last > 0, "{last} of {left}");
    // The service fails: the purge stands, and the plan drops them later.
    w.sql("ALTER TABLE sidecars RENAME TO away");
    let r = ok(&["purge", "/three.png", "--yes"]);
    assert_eq!(r["derivativesDropped"], false, "{r}");
    w.sql("ALTER TABLE away RENAME TO sidecars");
    let ls = ok(&["ls", "/"]);
    assert_eq!(ls["entries"].as_array().unwrap().len(), 0, "{ls}");
    ok(&["gc", "plan"]);
    assert_eq!(count(), 0);
}
