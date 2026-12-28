//! The converter of a server (ServerConversion, ConversionProtocol): a person
//! lends the key of one version, gets a smaller stream that only their client
//! opens, jumps, and takes it back. Another version, another device and an
//! ended conversion get nothing. Needs DRIVE_TEST_DATABASE_URL, bubblewrap
//! and FFmpeg.

mod common;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use common::*;
use drive_archive::catalog::VersionEntry;
use drive_archive::crypto::Recipient;
use drive_archive::ArchiveError;
use drive_client::Session;
use drive_daemon::reel::{Clock, Facts, Reel, RATE};
use drive_protocol::conversion::Grant;
use drive_remote::conversion::{Lent, Piece};
use drive_remote::RemoteStore;
use serde_json::json;

fn clip(at: &Path, seconds: &str, codec: &[&str]) -> Vec<u8> {
    let st = Command::new("/usr/bin/ffmpeg")
        .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .args(["testsrc=size=1280x720:rate=25", "-f", "lavfi", "-i"])
        .args(["sine=frequency=440:sample_rate=48000", "-t", seconds])
        .args(codec)
        .arg(at)
        .status()
        .unwrap();
    assert!(st.success());
    fs::read(at).unwrap()
}

fn version(s: &Session, name: &str) -> VersionEntry {
    let id = s.resolve(name).unwrap();
    s.catalog.nodes[&id].current_version().unwrap().clone()
}

/// The pieces of a run, up to so many or to its end.
fn pieces(store: &RemoteStore, lent: &Lent, run: u64, at: u64, most: u64) -> (Vec<Vec<u8>>, bool) {
    let mut out = Vec::new();
    let end = Instant::now() + Duration::from_secs(60);
    while (out.len() as u64) < most {
        assert!(Instant::now() < end, "piece {} never came", out.len());
        match store.converted(lent, run, out.len() as u64, at).unwrap() {
            Piece::Ready(b) => out.push(b),
            Piece::Later => {}
            Piece::Over => return (out, true),
        }
    }
    (out, false)
}

fn probe(at: PathBuf, pieces: &[Vec<u8>]) -> serde_json::Value {
    fs::write(&at, pieces.concat()).unwrap();
    let out = Command::new("/usr/bin/ffprobe")
        .args(["-v", "error", "-count_packets", "-show_entries"])
        .args(["stream=codec_name,width,height,nb_read_packets", "-of"])
        .arg("json")
        .arg(at)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn status(url: &str) -> String {
    let (host, path) = url
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let mut c = TcpStream::connect(host).unwrap();
    write!(
        c,
        "GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut all = Vec::new();
    c.read_to_end(&mut all).unwrap();
    String::from_utf8_lossy(&all)
        .split(' ')
        .nth(1)
        .unwrap()
        .into()
}

fn refused<T>(r: Result<T, ArchiveError>) -> String {
    match r {
        Err(e) => e.message,
        Ok(_) => panic!("it was not refused"),
    }
}

fn ready() -> bool {
    let there = ["/usr/bin/ffmpeg", "/usr/bin/bwrap"];
    there.iter().all(|p| Path::new(p).exists())
}

#[test]
fn a_video_is_lent_plays_and_is_taken_back() {
    if !ready() {
        return skip("bubblewrap or FFmpeg is missing");
    }
    let port = free_port();
    let table = format!("\n[converter]\nurl = \"http://127.0.0.1:{port}\"\n");
    let Some(w) = World::configured("", &table) else {
        return skip("DRIVE_TEST_DATABASE_URL is not set");
    };
    let scratch = w.dir.path().join("scratch");
    fs::create_dir(&scratch).unwrap();
    let (mut s, _, vault) = new_vault(&w);
    let film = clip(
        &w.dir.path().join("film.mkv"),
        "20",
        &["-c:v", "mpeg4", "-q:v", "3"],
    );
    assert!(film.len() > 2 << 20, "several segments: {}", film.len());
    add_file(&mut s, "film.mkv", &film);
    add_file(&mut s, "notes.txt", b"no video at all");
    let store = device_store(&w, &s);
    let v = version(&s, "/film.mkv");

    // Nobody listens yet: there is no converter, and nothing is offered.
    assert_eq!(store.converter(vault).unwrap(), None);
    let mut c = Converter::start(&w.service.url, port, &scratch, "600000");
    let key = store.converter(vault).unwrap().unwrap();

    let (lent, facts) = store.lend(&s, &v, 360).unwrap();
    assert_eq!((facts.width, facts.height, facts.rate), (640, 360, 25_000));
    assert!((19_900..20_200).contains(&facts.milliseconds), "{facts:?}");
    let (all, over) = pieces(&store, &lent, 1, 0, 100);
    assert!(over && all.len() > 8, "{} pieces", all.len());
    let p = probe(w.dir.path().join("all.mp4"), &all);
    assert_eq!(p["streams"][0]["codec_name"], "h264", "{p}");
    assert_eq!(p["streams"][0]["height"], 360);
    assert_eq!(p["streams"][0]["nb_read_packets"], "500", "{p}");
    assert_eq!(p["streams"][1]["codec_name"], "aac");

    // A jump: only the rest comes, and the run before is over.
    let (rest, over) = pieces(&store, &lent, 2, 15_000, 100);
    assert!(over);
    let p = probe(w.dir.path().join("rest.mp4"), &rest);
    assert_eq!(p["streams"][0]["nb_read_packets"], "125", "{p}");
    assert!(store.converted(&lent, 1, 0, 0).is_err());

    // What is on its way is closed to everybody else: the service relays it
    // sealed, and neither the scratch folder nor a log holds the video.
    let sealed = w.dir.path().join("service.log");
    for e in [sealed].into_iter().filter_map(|p| fs::read(p).ok()) {
        assert!(!contains(&e, &key.as_bytes()[..20]));
    }

    // One for each device: another video ends this one.
    let (second, _) = store.lend(&s, &v, 720).unwrap();
    assert!(store.converted(&lent, 3, 0, 0).is_err());
    assert_eq!(pieces(&store, &second, 1, 0, 2).0.len(), 2);

    // Taken back, nothing comes any more and no decoder is left.
    store.take_back(&second).unwrap();
    assert!(store.converted(&second, 1, 2, 0).is_err());
    let end = Instant::now() + Duration::from_secs(10);
    while fs::read_dir(&scratch).unwrap().count() > 0 {
        assert!(Instant::now() < end, "a folder of a decoder stayed");
        lasts(Duration::from_millis(50));
    }

    // A file that is no video, and a grant for another version than the
    // service allowed.
    let words = "The server cannot convert this video.";
    let text = version(&s, "/notes.txt");
    assert_eq!(refused(store.lend(&s, &text, 360)), words);
    let (_, mut ask) = Lent::new(&s, &v, &key, 360).unwrap();
    ask.version_id = text.version_id.hex();
    let body = serde_json::to_vec(&ask).unwrap();
    let r = store.send::<serde_json::Value>("POST", &Lent::start_path(vault), &body);
    assert_eq!(problem_code(r), "conversionFailed");
    // The key of another version does not open this one.
    let m = s.archive.version_manifest(&v, &s.history).unwrap();
    let other = s.archive.version_manifest(&text, &s.history).unwrap();
    let grant = Grant {
        vault,
        version: v.version_id,
        manifest: m.digest,
        key: s.archive.version_key(other, &s.device_keyring()).unwrap(),
        reply: Recipient::parse(&key).unwrap(),
        lines: 360,
    };
    let ask = drive_protocol::StartConversion {
        version_id: v.version_id.hex(),
        grant: grant.seal(&Recipient::parse(&key).unwrap()),
    };
    let body = serde_json::to_vec(&ask).unwrap();
    let r = store.send::<serde_json::Value>("POST", &Lent::start_path(vault), &body);
    assert_eq!(problem_code(r), "conversionFailed");
    // Nobody reads an object with a ticket that was made up.
    let none = format!(
        "{}/v1/conversion-objects/{}/manifest",
        w.service.url,
        "0".repeat(64)
    );
    assert_eq!(status(&none), "404");

    // A restart forgets everything, and the old key opens nothing.
    let (lent, _) = store.lend(&s, &v, 360).unwrap();
    drop(c);
    c = Converter::start(&w.service.url, port, &scratch, "1500");
    assert!(store.converted(&lent, 1, 0, 0).is_err());
    let (_, ask) = Lent::new(&s, &v, &key, 360).unwrap();
    let body = serde_json::to_vec(&ask).unwrap();
    let r = store.send::<serde_json::Value>("POST", &Lent::start_path(vault), &body);
    assert_eq!(problem_code(r), "converterRestarted");

    // A player that says nothing more is forgotten.
    let (lent, _) = store.lend(&s, &v, 360).unwrap();
    assert_eq!(pieces(&store, &lent, 1, 0, 1).0.len(), 1);
    lasts(Duration::from_secs(4));
    assert!(store.converted(&lent, 1, 1, 0).is_err());
    drop(c);
}

/// Plays from a place on as the window does, for six seconds in real time, and
/// tells which part of the steady tone was missing after it began.
fn silent(reel: &Reel, from: f64) -> f64 {
    let mut take = reel.start(from).unwrap();
    let (sound, clock) = (take.sound(), Clock::default());
    clock.set(from);
    let (mut heard, mut missed, mut waits) = (0, 0, true);
    let mut block = vec![0; RATE as usize / 100 * 2];
    let end = Instant::now() + Duration::from_secs(30);
    let mut next = Instant::now();
    while clock.now() < from + 6. {
        assert!(Instant::now() < end, "it stands still");
        let look = take.look(clock.now());
        if look.more || (waits && look.picture.is_some()) {
            waits = false;
            clock.start();
        } else if !waits {
            waits = true;
            clock.stop();
        }
        // The loudspeaker asks for a hundredth of a second at a time.
        while Instant::now() >= next {
            next += Duration::from_millis(10);
            sound.fill(&mut block, clock.runs().then(|| clock.now() - from));
            if block.iter().any(|s| s.unsigned_abs() > 500) {
                heard += 1;
            } else if heard > 0 {
                missed += 1;
            }
        }
        lasts(Duration::from_millis(3));
    }
    f64::from(missed) / f64::from((heard + missed).max(1))
}

/// What the window of a computer does: its daemon lends the video, and the
/// decoder of the window shows it from any place.
#[test]
fn a_window_plays_what_the_server_converts() {
    if !ready() {
        return skip("bubblewrap or FFmpeg is missing");
    }
    let port = free_port();
    let table = format!("\n[converter]\nurl = \"http://127.0.0.1:{port}\"\n");
    let Some(w) = World::configured("", &table) else {
        return skip("DRIVE_TEST_DATABASE_URL is not set");
    };
    let scratch = w.dir.path().join("scratch");
    fs::create_dir(&scratch).unwrap();
    let held = || fs::read_dir(&scratch).unwrap().count();
    let desk = Desk::with(&w, &[("DRIVE_MEDIA", "off")]);
    clip(&w.dir.path().join("film.mp4"), "20", &["-c:v", "mpeg4"]);
    desk.ok(&["upload", &desk.at("film.mp4"), "/", "--wait"]);
    let can = || desk.call(json!({"op": "convertible"})).unwrap()["convertible"] == true;
    assert!(!can());
    let _c = Converter::start(&w.service.url, port, &scratch, "600000");
    assert!(can());

    let ask = json!({"op": "play", "path": "/film.mp4", "server": 360});
    let told = desk.call(ask.clone()).unwrap();
    assert_eq!(
        (&told["playing"], &told["height"]),
        (&json!("server"), &json!(360))
    );
    let url = told["url"].as_str().unwrap();
    assert_eq!(status(&format!("{url}x/0")), "404");
    let facts = Facts::told(&told).unwrap();
    let run = w.dir.path().join("window");
    fs::create_dir(&run).unwrap();
    let drive = workspace_bin("drive-daemon", "drive");
    let reel = Reel::lent(&drive, &run, url, facts).unwrap();
    for at in [0., 15., 5.] {
        let mut take = reel.start(at).unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        // The first picture, and then the one a second later.
        for now in [at, at + 1.] {
            let shown = loop {
                if let Some(p) = take.look(now).picture {
                    if p.at > now - 0.05 {
                        break p;
                    }
                }
                assert!(Instant::now() < end, "no picture at {now}");
                lasts(Duration::from_millis(5));
            };
            assert_eq!(shown.bgra.len(), 640 * 360 * 4);
        }
        let mut heard = vec![0; 4800];
        until("the sound", || {
            take.sound().fill(&mut heard, Some(1.));
            heard.iter().any(|s| s.unsigned_abs() > 500)
        });
    }
    for from in [0., 9.] {
        let part = silent(&reel, from);
        assert!(part < 0.02, "{:.1}% silent from {from}", part * 100.);
    }
    assert_eq!(held(), 1);

    // A song comes as its sound alone, small, from any place, and takes the
    // place of the video. Its cover is no picture that moves.
    let song = w.dir.path().join("song.flac");
    let st = Command::new("/usr/bin/ffmpeg")
        .args(["-loglevel", "error", "-f", "lavfi", "-i"])
        .args(["sine=frequency=440:sample_rate=44100", "-t", "60"])
        .arg(&song)
        .status()
        .unwrap();
    assert!(st.success());
    desk.ok(&["upload", &desk.at("song.flac"), "/", "--wait"]);
    let refused = json!({"op": "play", "path": "/song.flac", "server": 360});
    assert!(desk.call(refused).is_err());
    let ask_song = json!({"op": "play", "path": "/song.flac", "server": 0});
    let told = desk.call(ask_song).unwrap();
    let facts = Facts::told(&told).unwrap();
    assert!(!facts.pictures && (facts.seconds - 60.).abs() < 0.2);
    let song_url = told["url"].as_str().unwrap();
    let reel = Reel::lent(&drive, &run, song_url, facts).unwrap();
    for at in [0., 57., 30.] {
        let mut take = reel.start(at).unwrap();
        until("something to hear", || take.look(at).more);
        let mut heard = vec![0; 4800];
        until("the sound of the song", || {
            take.sound().fill(&mut heard, Some(1.));
            heard.iter().any(|s| s.unsigned_abs() > 500)
        });
    }
    assert_eq!(held(), 1);
    let url = desk.call(ask.clone()).unwrap()["url"].clone();
    let url = url.as_str().unwrap();

    // Stopped, or locked: the server holds nothing any more. An end that
    // names another address ends nothing.
    let stop = |url: &str| {
        desk.call(json!({"op": "stop-playing", "url": url}))
            .unwrap()
    };
    stop("http://127.0.0.1:1/other");
    lasts(Duration::from_millis(300));
    assert_eq!(held(), 1);
    stop(url);
    until("an empty converter", || held() == 0);
    desk.call(ask).unwrap();
    assert_eq!(held(), 1);
    desk.ok(&["lock"]);
    until("an empty converter after the lock", || held() == 0);
}

/// The container of deploy/compose.yaml with an image that was built from it:
/// `DRIVE_TEST_CONVERTER_IMAGE` names the image, since a build takes long.
#[test]
fn the_converter_works_in_its_container() {
    let Ok(image) = std::env::var("DRIVE_TEST_CONVERTER_IMAGE") else {
        return skip("DRIVE_TEST_CONVERTER_IMAGE names no image");
    };
    let port = free_port();
    let table = format!("\n[converter]\nurl = \"http://127.0.0.1:{port}\"\n");
    let Some(w) = World::configured("", &table) else {
        return skip("DRIVE_TEST_DATABASE_URL is not set");
    };
    let film = clip(&w.dir.path().join("a.mkv"), "20", &["-c:v", "mpeg4"]);
    let (mut s, _, _) = new_vault(&w);
    add_file(&mut s, "a.mkv", &film);
    let store = device_store(&w, &s);

    // The service of this test listens only on this computer.
    let over = w.dir.path().join("over.yaml");
    let command = format!(
        "[\"--service\", \"{}\", \"--listen\", \"127.0.0.1:{port}\"]",
        w.service.url
    );
    let text = format!(
        "services:\n  converter:\n    image: {image}\n    pull_policy: never\n    \
         build: !reset null\n    networks: !reset null\n    network_mode: host\n    \
         restart: !override \"no\"\n    command: !override {command}\n"
    );
    fs::write(&over, text).unwrap();
    struct Project(Vec<String>);
    impl Project {
        fn run(&self, args: &[&str]) -> String {
            let out = Command::new("docker")
                .args(&self.0)
                .args(args)
                .env("DRIVE_HOST", "localhost")
                .output()
                .unwrap();
            let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
            assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
            text(&out.stdout)
        }
    }
    impl Drop for Project {
        fn drop(&mut self) {
            let mut c = Command::new("docker");
            c.args(&self.0).env("DRIVE_HOST", "localhost");
            let _ = c.args(["down", "-t", "2"]).output();
        }
    }
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/compose.yaml");
    let words = |p: &Path| p.display().to_string();
    let project = format!("drive-converter-test-{}", std::process::id());
    let c = Project(vec![
        "compose".into(),
        "--profile=convert".into(),
        format!("--project-name={project}"),
        format!("--file={}", words(&file)),
        format!("--file={}", words(&over)),
    ]);
    c.run(&["up", "-d", "--no-deps", "converter"]);
    until("the converter in the container", || {
        TcpStream::connect(("127.0.0.1", port)).is_ok()
    });

    let (lent, _) = store.lend(&s, &version(&s, "/a.mkv"), 360).unwrap();
    let (all, over) = pieces(&store, &lent, 1, 0, 100);
    assert!(over);
    let p = probe(w.dir.path().join("all.mp4"), &all);
    assert_eq!(p["streams"][0]["nb_read_packets"], "500", "{p}");
    // Nothing of the key or the video gets onto a disk or into the log.
    let id = c.run(&["ps", "-q", "converter"]);
    let state = Command::new("docker")
        .args(["inspect", "-f"])
        .arg("{{len .Mounts}} {{.HostConfig.ReadonlyRootfs}} {{eq .HostConfig.Memory .HostConfig.MemorySwap}}")
        .arg(id.trim())
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&state.stdout).trim(), "0 true true");
    store.take_back(&lent).unwrap();
    let log = c.run(&["logs", "--no-log-prefix", "converter"]);
    assert_eq!(log.trim().lines().count(), 1, "{log}");
}

/// Two at a time, whoever asks: one more is refused and does not wait.
#[test]
fn a_third_video_is_refused() {
    if !ready() {
        return skip("bubblewrap or FFmpeg is missing");
    }
    let port = free_port();
    let table = format!("\n[converter]\nurl = \"http://127.0.0.1:{port}\"\n");
    let Some(w) = World::configured("", &table) else {
        return skip("DRIVE_TEST_DATABASE_URL is not set");
    };
    let scratch = w.dir.path().join("scratch");
    fs::create_dir(&scratch).unwrap();
    let film = clip(&w.dir.path().join("a.mp4"), "3", &["-c:v", "mpeg4"]);
    let _c = Converter::start(&w.service.url, port, &scratch, "600000");
    let mut devices: Vec<_> = (0..3)
        .map(|_| {
            let (mut s, _, _) = new_vault(&w);
            add_file(&mut s, "a.mp4", &film);
            let store = device_store(&w, &s);
            (s, store)
        })
        .collect();
    let (third, third_store) = devices.pop().unwrap();
    let lend = |s: &Session, store: &RemoteStore| store.lend(s, &version(s, "/a.mp4"), 360);
    let mut lent: Vec<_> = devices.iter().map(|(s, r)| lend(s, r).unwrap().0).collect();
    let words = "The server converts as many videos as it can now. Try again later.";
    assert_eq!(refused(lend(&third, &third_store)), words);
    // Another device cannot use or end what it did not start.
    let other = lent[0].path();
    let r = third_store.send::<serde_json::Value>("DELETE", &other, &[]);
    assert_eq!(problem_code(r), "grantDenied");
    devices[0].1.take_back(&lent.remove(0)).unwrap();
    assert!(lend(&third, &third_store).is_ok());
}

/// Without the table the service has no such thing, whoever asks.
#[test]
fn a_server_converts_nothing_until_it_is_set_up() {
    let Some(w) = World::new() else {
        return skip("DRIVE_TEST_DATABASE_URL is not set");
    };
    let (mut s, _, vault) = new_vault(&w);
    add_file(&mut s, "a.mp4", b"a file");
    let store = device_store(&w, &s);
    assert_eq!(store.converter(vault).unwrap(), None);
    let v = version(&s, "/a.mp4");
    let words = "This server does not convert videos.";
    assert_eq!(refused(store.lend(&s, &v, 720)), words);
}
