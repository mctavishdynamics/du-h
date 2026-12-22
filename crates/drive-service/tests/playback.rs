//! Playback and seeking from the trusted playback layer (VideoPlayback,
//! SparseReads): a local player reads a multi-segment video through ranges,
//! every served byte is the verified plaintext, and the address stops
//! working when the device locks. Needs DRIVE_TEST_DATABASE_URL and FFmpeg.

mod common;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::Command;

use common::*;

fn s(p: &Path) -> String {
    p.display().to_string()
}

/// One HTTP request; returns the status line, headers and body.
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
    c.read_to_end(&mut all).unwrap();
    let at = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    (
        String::from_utf8_lossy(&all[..at]).into_owned(),
        all[at + 4..].to_vec(),
    )
}

#[test]
fn a_local_player_plays_and_seeks_verified_bytes() {
    if !Path::new("/usr/bin/ffmpeg").exists() {
        eprintln!("skipped: FFmpeg is missing");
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
    fs::write(&pass, "play passphrase\n").unwrap();
    let d = DaemonProc::spawn_with(
        &bin,
        &w.dir.path().join("device"),
        "",
        &[],
        &[("DRIVE_MEDIA", "off")],
    );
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
        "--label",
        "desktop",
    ]);
    // A video with its index at the end, so that a player must seek.
    let clip = w.dir.path().join("clip.mp4");
    let st = Command::new("/usr/bin/ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=640x360:rate=25",
            "-t",
            "8",
            "-vf",
            "noise=alls=60:allf=t+u",
            "-pix_fmt",
            "yuv420p",
            "-b:v",
            "4M",
            "-minrate",
            "4M",
            "-maxrate",
            "4M",
            "-bufsize",
            "1M",
        ])
        .arg(&clip)
        .status()
        .unwrap();
    assert!(st.success());
    let original = fs::read(&clip).unwrap();
    assert!(original.len() > 3 * 1024 * 1024, "{} bytes", original.len());
    ok(&["upload", &s(&clip), "/", "--wait"]);

    let r = ok(&["play", "/clip.mp4"]);
    let url = r["url"].as_str().unwrap().to_string();
    assert_eq!(r["contentType"], "video/mp4");
    assert!(url.starts_with("http://127.0.0.1:"));

    // Ranges across segment boundaries are the original bytes.
    let mib = 1024 * 1024;
    for (a, b) in [
        (0usize, 99usize),
        (mib - 10, mib + 10),
        (2 * mib + 5, 3 * mib + 77),
    ] {
        let (head, body) = get(&url, Some(&format!("bytes={a}-{b}")));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert_eq!(body, original[a..=b], "range {a}-{b}");
    }
    let (head, body) = get(&url, Some("bytes=-1000"));
    assert!(
        head.contains(&format!("Content-Range: bytes {}-", original.len() - 1000)),
        "{head}"
    );
    assert_eq!(body, original[original.len() - 1000..]);
    let (head, body) = get(&url, None);
    assert!(head.starts_with("HTTP/1.1 200"));
    assert_eq!(body, original);
    // A wrong token gets nothing.
    let (head, _) = get(&format!("{}x", url), None);
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");

    // A standard player reads the stream, seeking to the index at the end.
    let probe = Command::new("/usr/bin/ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
            &url,
        ])
        .output()
        .unwrap();
    let duration: f64 = String::from_utf8_lossy(&probe.stdout)
        .trim()
        .parse()
        .unwrap_or(0.0);
    assert!(
        (duration - 8.0).abs() < 0.5,
        "duration {duration}: {}",
        String::from_utf8_lossy(&probe.stderr)
    );
    // And decodes a frame after a seek to the middle.
    let frame = w.dir.path().join("frame.png");
    let st = Command::new("/usr/bin/ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-y",
            "-ss",
            "5",
            "-i",
            &url,
            "-frames:v",
            "1",
        ])
        .arg(&frame)
        .status()
        .unwrap();
    assert!(st.success() && frame.exists());

    // Locking stops the server.
    ok(&["lock"]);
    assert!(TcpStream::connect(
        url.strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap()
    )
    .map(|mut c| {
        let _ = write!(c, "GET / HTTP/1.1\r\n\r\n");
        let mut b = Vec::new();
        let _ = c.read_to_end(&mut b);
        b.is_empty() || String::from_utf8_lossy(&b).starts_with("HTTP/1.1 404")
    })
    .unwrap_or(true));
}
