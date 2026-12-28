//! A real video through the sandbox and its bridge, from a server that
//! stands for the player of the daemon.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_daemon::reel::{self, Look, Reel, Take};

/// Serves ranges of a file below `/token`, and counts what it gave.
fn serve(bytes: Vec<u8>) -> (String, Arc<AtomicU64>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/token", listener.local_addr().unwrap());
    let (bytes, given) = (Arc::new(bytes), Arc::<AtomicU64>::default());
    let count = given.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let (bytes, count) = (bytes.clone(), count.clone());
            std::thread::spawn(move || -> Option<()> {
                let mut out = conn.try_clone().ok()?;
                let mut lines = BufReader::new(conn).lines();
                loop {
                    let first = lines.next()?.ok()?;
                    let mut from = 0;
                    loop {
                        let h = lines.next()?.ok()?.to_ascii_lowercase();
                        if h.is_empty() {
                            break;
                        }
                        if let Some(r) = h.strip_prefix("range: bytes=") {
                            from = r.split('-').next()?.parse().ok()?;
                        }
                    }
                    if !first.starts_with("GET /token ") {
                        out.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                            .ok()?;
                        continue;
                    }
                    let all = bytes.len();
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\n\
                         Content-Length: {}\r\nContent-Range: bytes {from}-{}/{all}\r\n\r\n",
                        all - from,
                        all - 1
                    );
                    out.write_all(head.as_bytes()).ok()?;
                    for part in bytes[from..].chunks(1 << 16) {
                        out.write_all(part).ok()?;
                        count.fetch_add(part.len() as u64, Ordering::Relaxed);
                    }
                }
            });
        }
    });
    (url, given)
}

/// Waits until a take has something to say about this moment.
fn see(take: &mut Take, now: f64, is: impl Fn(&Look) -> bool) -> Look {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let look = take.look(now);
        if is(&look) {
            return look;
        }
        assert!(Instant::now() < end, "nothing came");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_song_plays_from_any_place_and_is_not_decoded_all_at_once() {
    let drive = Path::new(env!("CARGO_BIN_EXE_drive"));
    if !reel::ready(drive) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("song.flac");
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .arg("sine=frequency=440:duration=300")
        .arg(&file)
        .status();
    assert!(made.unwrap().success());
    let (url, _) = serve(std::fs::read(&file).unwrap());
    let at = dir.path().join("run");
    std::fs::create_dir(&at).unwrap();
    let reel = Reel::open(drive, &at, &url, (320, 320)).unwrap();
    let f = reel.facts();
    assert!(
        !f.pictures && f.sound && (f.seconds - 300.).abs() < 0.2,
        "{f:?}"
    );

    let mut take = reel.start(0.).unwrap();
    let look = see(&mut take, 0., |l| l.more);
    assert!(look.picture.is_none() && !look.ended);
    let mut out = vec![0; 4800];
    take.sound().fill(&mut out, Some(0.));
    assert!(out.iter().any(|s| s.unsigned_abs() > 500), "no sound");
    // It holds about a minute, and leaves out what is long over: nothing for
    // a place after two minutes is there yet.
    std::thread::sleep(Duration::from_secs(2));
    take.sound().fill(&mut out, Some(120.));
    assert!(out.iter().all(|s| *s == 0), "all of it was decoded");
    drop(take);

    let mut take = reel.start(299.).unwrap();
    see(&mut take, 299., |l| l.more);
    let sound = take.sound();
    let end = Instant::now() + Duration::from_secs(20);
    let mut heard = 0.;
    let look = loop {
        sound.fill(&mut out, Some(heard));
        heard += 0.05;
        let look = take.look(299. + heard);
        if look.ended {
            break look;
        }
        assert!(Instant::now() < end, "it does not end");
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(!look.nothing);
}

#[test]
fn a_video_plays_from_any_place_inside_the_sandbox() {
    let drive = Path::new(env!("CARGO_BIN_EXE_drive"));
    if !reel::ready(drive) {
        assert!(
            std::env::var_os("DRIVE_TEST_ALLOW_SKIP").is_some(),
            "FFmpeg or the sandbox is missing"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("v.mp4");
    // A dark half and a bright one, with a tone. The index stands at the end.
    let made = Command::new("/usr/bin/ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .arg(
            "color=black:size=640x360:rate=25:duration=30[a];\
             color=white:size=640x360:rate=25:duration=30[b];\
             [a][b]concat,noise=alls=20:allf=t",
        )
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=60"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt"])
        .args(["yuv420p", "-g", "50", "-c:a", "aac"])
        .arg(&file)
        .status()
        .unwrap();
    assert!(made.success());
    let bytes = std::fs::read(&file).unwrap();
    let all = bytes.len() as u64;
    let (url, given) = serve(bytes);
    let at = dir.path().join("run");
    std::fs::create_dir(&at).unwrap();

    let reel = Reel::open(drive, &at, &url, (320, 320)).unwrap();
    let f = reel.facts();
    assert_eq!((f.width, f.height, f.rate, f.sound), (320, 180, 25., true));
    assert!((f.seconds - 60.).abs() < 0.2, "{f:?}");

    let bright = |l: &Look| {
        let p = l.picture.as_ref().unwrap();
        assert_eq!(p.bgra.len(), 320 * 180 * 4);
        let sum: u64 = p.bgra.chunks(4).map(|c| u64::from(c[1])).sum();
        sum / (320 * 180) > 128
    };
    let mut take = reel.start(0.).unwrap();
    let first = see(&mut take, 0., |l| l.picture.is_some());
    assert_eq!(first.picture.as_ref().unwrap().at, 0.);
    assert!(!bright(&first));
    // Only a few pictures are decoded ahead, and so not all is read.
    std::thread::sleep(Duration::from_millis(500));
    assert!(take.look(0.).picture.is_none());
    let mut out = vec![0; 4800];
    take.sound().fill(&mut out, Some(0.05));
    assert!(out.iter().any(|s| s.unsigned_abs() > 500), "no sound");
    drop(take);
    let read = given.load(Ordering::Relaxed);
    assert!(read < all / 2, "{read} of {all}");

    // From the bright half on, to the end.
    let mut take = reel.start(58.).unwrap();
    let there = see(&mut take, 58., |l| l.picture.is_some());
    assert!(bright(&there));
    let mut last = 58.;
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let look = take.look(100.);
        if let Some(p) = &look.picture {
            last = p.at;
        }
        if look.ended {
            break;
        }
        assert!(Instant::now() < end, "it does not end");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!((59.5..60.5).contains(&last), "{last}");
    drop(take);

    // Nothing stays, and what another window left behind goes.
    drop(reel);
    assert_eq!(std::fs::read_dir(&at).unwrap().count(), 0);
    std::fs::create_dir(at.join("reel-left")).unwrap();
    assert!(Reel::open(drive, &at, &url.replace("token", "other"), (320, 320)).is_err());
    assert_eq!(std::fs::read_dir(&at).unwrap().count(), 0);
    assert!(Reel::open(drive, &at, "http://192.0.2.1:80/token", (320, 320)).is_err());
}
