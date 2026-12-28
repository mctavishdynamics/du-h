//! The converter of a server: a program beside the service that makes a
//! smaller stream of one video or song while a person plays it. A client lends it
//! the version key of that file, sealed for a key pair that exists only in
//! the memory of this process. It has no database, no keystore and no journal,
//! reads the encrypted objects through the service, and gives every answer
//! encrypted. When a conversion ends, its key and all it made are dropped.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use drive_archive::archive::Archive;
use drive_archive::crypto::{self, Identity, Recipient};
use drive_archive::model::{Manifest, ManifestSecret, OpenedManifest, SegmentRef};
use drive_archive::{ArchiveError, Digest, Id};
use drive_protocol::conversion::{Facts, Grant, GRANT_BYTES, PIECE_BYTES, SOUND};
use serde_json::{json, Value};

use crate::player::Ranges;
use crate::proxy::{LOW, STANDARD};
use crate::reel::{Form, Reel};

/// Files at a time.
const MOST: usize = 2;
/// Without a request for this long the player is gone.
const IDLE: Duration = Duration::from_secs(3 * 60);
const LONGEST: Duration = Duration::from_secs(6 * 3600);
/// Pieces that are made ahead, of about two seconds each.
const AHEAD: usize = 4;
/// Encrypted objects that FFmpeg reads around in.
const KEPT: usize = 3;
/// How long a request waits for a piece before it asks again.
const WAIT: Duration = Duration::from_secs(8);
/// The largest manifest of a version.
const MANIFEST: usize = drive_archive::encoding::MAX_RECORD_BYTES;

fn idle() -> Duration {
    crate::hook!("DRIVE_TEST_CONVERT_IDLE_MS")
        .and_then(|v| v.parse().ok())
        .map_or(IDLE, Duration::from_millis)
}

/// Asks the service inside the network of the deployment for bytes.
fn fetch(service: &str, path: &str, most: usize) -> Result<Vec<u8>, String> {
    let host = service.strip_prefix("http://").ok_or("no http address")?;
    let host = host.trim_end_matches('/');
    let say = |e: std::io::Error| format!("the service: {e}");
    let mut conn = TcpStream::connect(host).map_err(say)?;
    conn.set_read_timeout(Some(Duration::from_secs(60)))
        .map_err(say)?;
    conn.set_write_timeout(Some(Duration::from_secs(30)))
        .map_err(say)?;
    write!(
        conn,
        "GET {}{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n",
        drive_protocol::PREFIX
    )
    .map_err(say)?;
    let mut from = BufReader::new(conn);
    let (first, length) = head(&mut from).map_err(say)?;
    let status = first.split(' ').nth(1).unwrap_or("");
    if status != "200" {
        return Err(format!("the service answered {status}"));
    }
    let length = length.ok_or("the service gave no length")?;
    if length > most {
        return Err("the service gave too much".into());
    }
    let mut out = vec![0; length];
    from.read_exact(&mut out).map_err(say)?;
    Ok(out)
}

/// The first line of a message and the length of its body.
fn head(from: &mut impl BufRead) -> std::io::Result<(String, Option<usize>)> {
    let line = |from: &mut dyn BufRead| {
        let mut l = String::new();
        from.take(16 << 10).read_line(&mut l)?;
        Ok::<_, std::io::Error>(l)
    };
    let first = line(from)?;
    let mut length = None;
    for _ in 0..100 {
        let l = line(from)?;
        if l.trim_end().is_empty() {
            return Ok((first.trim_end().into(), length));
        }
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().ok();
            }
        }
    }
    Err(std::io::Error::other("the head is too long"))
}

/// One version of a file, opened with the key that a person lent.
struct Source {
    service: String,
    ticket: String,
    manifest: OpenedManifest,
    secret: ManifestSecret,
    key: Identity,
    kept: Mutex<VecDeque<(Id, Arc<Vec<u8>>)>>,
}

impl Source {
    fn open(service: &str, ticket: &str, grant: &Grant) -> Result<Self, String> {
        let path = format!("/conversion-objects/{ticket}/manifest");
        let bytes = fetch(service, &path, MANIFEST)?;
        let say = |e: ArchiveError| e.message;
        if Digest::of(&bytes) != grant.manifest {
            return Err("the manifest is another one".into());
        }
        let manifest = Manifest::open(&bytes).map_err(say)?;
        let m = &manifest.manifest;
        if m.vault_id != grant.vault || m.version_id != grant.version {
            return Err("the manifest is of another version".into());
        }
        let secret = m.open_secret(&grant.key).map_err(say)?;
        Ok(Self {
            service: service.into(),
            ticket: ticket.into(),
            secret,
            manifest,
            key: grant.key.clone_identity(),
            kept: Mutex::default(),
        })
    }

    fn object(&self, s: &SegmentRef) -> Result<Arc<Vec<u8>>, ArchiveError> {
        let mut kept = self.kept.lock().expect("objects");
        if let Some((_, b)) = kept.iter().find(|(id, _)| *id == s.object_id) {
            return Ok(b.clone());
        }
        let path = format!("/conversion-objects/{}/{}", self.ticket, s.object_id);
        let most = crypto::MAX_SEGMENT_CIPHERTEXT + (64 << 10);
        let bytes = fetch(&self.service, &path, most).map_err(ArchiveError::missing)?;
        let bytes = Arc::new(bytes);
        kept.push_back((s.object_id, bytes.clone()));
        if kept.len() > KEPT {
            kept.pop_front();
        }
        Ok(bytes)
    }

    fn read(&self, at: u64, n: u64) -> Result<Vec<u8>, String> {
        let get = |s: &SegmentRef| self.object(s);
        Archive::read_opened_range(&self.manifest, &self.secret, &self.key, at, n, &get)
            .map_err(|e| e.message)
    }
}

/// The fragments of one run of the encoder, from a place on.
struct Run {
    number: u64,
    child: Mutex<Child>,
    pieces: Mutex<Pieces>,
    changed: Condvar,
}

#[derive(Default)]
struct Pieces {
    /// The number of the first piece that is still here.
    first: u64,
    ready: VecDeque<Vec<u8>>,
    over: bool,
    stop: bool,
}

impl Run {
    /// The sandbox ends with the thread that started it, so the encoder is
    /// started by the thread that reads from it, and not by that of a request.
    fn begin(
        number: u64,
        reel: &Arc<Reel>,
        at: f64,
        form: Form,
        reply: &Recipient,
    ) -> Result<Arc<Self>, String> {
        let (tell, told) = std::sync::mpsc::channel();
        let (reel, reply) = (reel.clone(), reply.clone());
        std::thread::spawn(move || {
            let started = reel.encode(at, &form).and_then(|mut child| {
                let out = child.stdout.take().ok_or("the encoder has no output")?;
                let run = Arc::new(Self {
                    number,
                    child: Mutex::new(child),
                    pieces: Mutex::default(),
                    changed: Condvar::new(),
                });
                Ok((run, out))
            });
            match started {
                Ok((run, out)) => {
                    let _ = tell.send(Ok(run.clone()));
                    run.cut(out, &reply);
                }
                Err(e) => drop(tell.send(Err(e))),
            }
        });
        told.recv().map_err(|e| e.to_string())?
    }

    fn end(&self) {
        self.pieces.lock().expect("pieces").stop = true;
        self.changed.notify_all();
        let mut child = self.child.lock().expect("encoder");
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Cuts the output of the encoder where a fragment ends.
    fn cut(&self, mut from: impl Read, reply: &Recipient) {
        let mut piece = Vec::new();
        while let Ok(Some(kind)) = a_box(&mut from, &mut piece) {
            // The beginning is a piece of its own, and then each fragment.
            if &kind != b"moov" && &kind != b"mdat" {
                continue;
            }
            let sealed = crypto::seal(&std::mem::take(&mut piece), &[reply]);
            let mut p = self.pieces.lock().expect("pieces");
            while p.ready.len() >= AHEAD && !p.stop {
                p = self.changed.wait(p).expect("pieces");
            }
            if p.stop {
                return;
            }
            p.ready.push_back(sealed);
            self.changed.notify_all();
        }
        self.pieces.lock().expect("pieces").over = true;
        self.changed.notify_all();
    }

    /// The piece with this number. A client that lost an answer asks for the
    /// same again, so a piece stays until the next is asked for.
    fn piece(&self, n: u64) -> Answer {
        let end = Instant::now() + WAIT;
        let mut p = self.pieces.lock().expect("pieces");
        if n < p.first {
            return Answer::Gone;
        }
        while p.first < n && !p.ready.is_empty() {
            p.ready.pop_front();
            p.first += 1;
            self.changed.notify_all();
        }
        loop {
            if p.stop || n > p.first + p.ready.len() as u64 {
                return Answer::Gone;
            }
            if let Some(b) = p.ready.get((n - p.first) as usize) {
                return Answer::Piece(b.clone());
            }
            if p.over {
                return Answer::Over;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Answer::Later;
            }
            p = self.changed.wait_timeout(p, left).expect("pieces").0;
        }
    }
}

enum Answer {
    Piece(Vec<u8>),
    Later,
    Over,
    Gone,
}

/// Reads one box of an MP4 and adds it to `out`. Gives its kind, or nothing
/// at the end.
fn a_box(from: &mut impl Read, out: &mut Vec<u8>) -> std::io::Result<Option<[u8; 4]>> {
    let mut start = [0; 8];
    if from.read(&mut start[..1])? == 0 {
        return Ok(None);
    }
    from.read_exact(&mut start[1..])?;
    let size = u32::from_be_bytes([start[0], start[1], start[2], start[3]]) as usize;
    if !(8..=PIECE_BYTES / 2).contains(&size) || out.len() + size > PIECE_BYTES / 2 {
        return Err(std::io::Error::other("a box of a wrong size"));
    }
    out.extend_from_slice(&start);
    let at = out.len();
    out.resize(at + size - 8, 0);
    from.read_exact(&mut out[at..])?;
    Ok(Some([start[4], start[5], start[6], start[7]]))
}

/// One conversion. All that it holds is in memory, and goes when it ends.
struct Conversion {
    device: String,
    form: Form,
    reply: Recipient,
    reel: Arc<Reel>,
    run: Mutex<Option<Arc<Run>>>,
    /// Ends the address that FFmpeg reads from.
    stop: Arc<AtomicBool>,
    began: Instant,
    last: Mutex<Instant>,
}

impl Drop for Conversion {
    fn drop(&mut self) {
        self.end();
    }
}

impl Conversion {
    fn end(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(r) = self.run.lock().expect("run").take() {
            r.end();
        }
    }

    fn piece(&self, run: u64, n: u64, at: f64) -> Result<Answer, String> {
        *self.last.lock().expect("last") = Instant::now();
        let current = {
            let mut now = self.run.lock().expect("run");
            match &*now {
                Some(r) if r.number == run => r.clone(),
                Some(r) if r.number > run => return Ok(Answer::Gone),
                _ if n > 0 || self.stop.load(Ordering::Relaxed) => return Ok(Answer::Gone),
                _ => {
                    if let Some(r) = now.take() {
                        r.end();
                    }
                    let r = Run::begin(run, &self.reel, at, self.form, &self.reply)?;
                    *now = Some(r.clone());
                    r
                }
            }
        };
        let answer = current.piece(n);
        *self.last.lock().expect("last") = Instant::now();
        Ok(answer)
    }
}

/// The measures for at most so many lines, counted at the shorter edge.
fn form(width: u32, height: u32, lines: u64) -> Form {
    let q = if lines == LOW.edge { LOW } else { STANDARD };
    let fit = (q.edge as f64 / f64::from(width.min(height).max(1))).min(1.);
    // A picture that is far wider than high stays within the level.
    let fit = fit.min(1920. / f64::from(width.max(height).max(1)));
    let even = |n: u32| ((f64::from(n) * fit / 2.).round() as u32 * 2).max(2);
    Form {
        width: even(width),
        height: even(height),
        bitrate: q.bitrate,
        audio: q.audio,
    }
}

/// Why a conversion does not start: what the service passes on.
struct Refusal(u16, &'static str);

pub struct Converter {
    service: String,
    program: PathBuf,
    scratch: PathBuf,
    key: Identity,
    running: Mutex<HashMap<String, Arc<Conversion>>>,
    /// Places that are taken while a video is opened.
    opening: Mutex<usize>,
}

impl Converter {
    pub fn new(service: &str, program: &Path, scratch: &Path) -> Result<Arc<Self>, String> {
        if !crate::reel::ready(program) {
            return Err("FFmpeg or the sandbox is missing".into());
        }
        Ok(Arc::new(Self {
            service: service.into(),
            program: program.into(),
            scratch: scratch.into(),
            key: Identity::generate(),
            running: Mutex::default(),
            opening: Mutex::default(),
        }))
    }

    /// Answers the service until the process ends.
    pub fn serve(self: Arc<Self>, listener: TcpListener) {
        let me = self.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(idle().min(Duration::from_secs(5)));
            me.forget(|c| {
                c.began.elapsed() > LONGEST || c.last.lock().expect("last").elapsed() > idle()
            });
        });
        for conn in listener.incoming().flatten() {
            let me = self.clone();
            std::thread::spawn(move || {
                let _ = me.answer(conn);
            });
        }
    }

    fn forget(&self, which: impl Fn(&Conversion) -> bool) {
        let gone: Vec<_> = {
            let mut running = self.running.lock().expect("conversions");
            let ids: Vec<_> = running
                .iter()
                .filter(|(_, c)| which(c))
                .map(|(id, _)| id.clone())
                .collect();
            ids.iter().filter_map(|id| running.remove(id)).collect()
        };
        for c in gone {
            c.end();
        }
    }

    fn start(&self, ask: &Value) -> Result<Vec<u8>, Refusal> {
        let text = |k: &str| ask[k].as_str().unwrap_or_default().to_string();
        let (id, device) = (text("id"), text("device"));
        self.forget(|c| c.device == device);
        {
            let mut opening = self.opening.lock().expect("places");
            if *opening + self.running.lock().expect("conversions").len() >= MOST {
                return Err(Refusal(409, "converterBusy"));
            }
            *opening += 1;
        }
        let opened = self.open(ask, &device);
        let mut opening = self.opening.lock().expect("places");
        *opening -= 1;
        let (conversion, facts) = opened?;
        self.running
            .lock()
            .expect("conversions")
            .insert(id, Arc::new(conversion));
        Ok(facts)
    }

    fn open(&self, ask: &Value, device: &str) -> Result<(Conversion, Vec<u8>), Refusal> {
        // A reason could tell something about the file, so it stays here.
        let failed = |_| Refusal(422, "conversionFailed");
        let sealed = ask["grant"].as_str().unwrap_or_default();
        let sealed = drive_protocol::b64::decode(sealed).map_err(failed)?;
        let grant =
            Grant::open(&sealed, &self.key).map_err(|_| Refusal(412, "converterRestarted"))?;
        // The service allowed this version, and the grant has to be for it.
        if ask["version"].as_str() != Some(&grant.version.hex()) {
            return Err(failed("another version".to_string()));
        }
        let ticket = ask["ticket"].as_str().unwrap_or_default();
        let source = Source::open(&self.service, ticket, &grant).map_err(failed)?;
        let stop = Arc::<AtomicBool>::default();
        let url = self.lend(source, stop.clone()).map_err(failed)?;
        let whole = (1 << 15, 1 << 15);
        let reel = Reel::open(&self.program, &self.scratch, &url, whole).map_err(|e| {
            stop.store(true, Ordering::Relaxed);
            failed(e)
        })?;
        let f = reel.facts();
        let song = grant.lines == SOUND;
        if !(if song { f.sound } else { f.pictures }) {
            stop.store(true, Ordering::Relaxed);
            return Err(failed("the file has nothing of what was asked".into()));
        }
        let milliseconds = (f.seconds * 1000.) as u64;
        let (form, facts) = if song {
            let form = Form {
                width: 0,
                height: 0,
                bitrate: 0,
                audio: STANDARD.audio,
            };
            let facts = Facts {
                milliseconds,
                width: 0,
                height: 0,
                content_type: "audio/mp4; codecs=\"mp4a.40.2\"".into(),
                rate: 0,
            };
            (form, facts)
        } else {
            let form = form(f.width, f.height, grant.lines);
            let sound = if f.sound { ", mp4a.40.2" } else { "" };
            let facts = Facts {
                milliseconds,
                width: form.width.into(),
                height: form.height.into(),
                content_type: format!("video/mp4; codecs=\"avc1.640028{sound}\""),
                rate: (f.rate.min(30.) * 1000.).round() as u64,
            };
            (form, facts)
        };
        let conversion = Conversion {
            device: device.into(),
            form,
            reply: grant.reply.clone(),
            reel: Arc::new(reel),
            run: Mutex::default(),
            stop,
            began: Instant::now(),
            last: Mutex::new(Instant::now()),
        };
        Ok((conversion, facts.seal(&grant.reply)))
    }

    /// An address of this process at which FFmpeg reads the video. The source
    /// and its key go with it.
    fn lend(&self, source: Source, stop: Arc<AtomicBool>) -> Result<String, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = Id::random().hex();
        let url = format!("http://127.0.0.1:{port}/{token}");
        let source = Arc::new(source);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((conn, _)) => {
                        let (source, stop, token) = (source.clone(), stop.clone(), token.clone());
                        std::thread::spawn(move || {
                            let last = Mutex::new(Instant::now());
                            let ranges = Ranges {
                                token: &token,
                                size: source.secret.size,
                                content_type: "application/octet-stream",
                                stop: &stop,
                                last: &last,
                            };
                            let _ = ranges.serve(conn, &|at, n| source.read(at, n));
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        Ok(url)
    }

    fn answer(&self, mut conn: TcpStream) -> std::io::Result<()> {
        conn.set_read_timeout(Some(Duration::from_secs(30)))?;
        conn.set_write_timeout(Some(Duration::from_secs(60)))?;
        let mut from = BufReader::new(conn.try_clone()?);
        let (first, length) = head(&mut from)?;
        let mut words = first.split(' ');
        let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let mut say = |status: u16, body: &[u8]| {
            write!(
                conn,
                "HTTP/1.1 {status} -\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )?;
            conn.write_all(body)
        };
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match (method, &parts[..]) {
            ("GET", ["key"]) => say(200, self.key.recipient().text().as_bytes()),
            ("POST", ["start"]) => {
                let length = length.unwrap_or(0);
                if length > 4 * GRANT_BYTES {
                    return say(413, b"");
                }
                let mut body = vec![0; length];
                from.read_exact(&mut body)?;
                let ask = serde_json::from_slice(&body).unwrap_or(Value::Null);
                match self.start(&ask) {
                    Ok(facts) => say(200, &facts),
                    Err(Refusal(status, code)) => {
                        say(status, json!({ "code": code }).to_string().as_bytes())
                    }
                }
            }
            ("GET", ["piece", id, run, n, at]) => {
                let found = self.running.lock().expect("conversions").get(*id).cloned();
                let numbers = (run.parse(), n.parse(), at.parse::<u64>());
                let (Some(c), (Ok(run), Ok(n), Ok(at))) = (found, numbers) else {
                    return say(404, b"");
                };
                match c.piece(run, n, at as f64 / 1000.) {
                    Ok(Answer::Piece(b)) => say(200, &b),
                    Ok(Answer::Later) => say(202, b""),
                    Ok(Answer::Over) => say(204, b""),
                    Ok(Answer::Gone) | Err(_) => say(404, b""),
                }
            }
            ("DELETE", [id]) => {
                let gone = self.running.lock().expect("conversions").remove(*id);
                if let Some(c) = gone {
                    c.end();
                }
                say(204, b"")
            }
            _ => say(404, b""),
        }
    }
}

/// Runs the converter until the process ends. `drive convert`.
pub fn run(service: &str, listen: &str) -> Result<(), String> {
    // SAFETY: plain system calls. The memory of this process holds keys: it
    // goes into no core dump, and no other program may look into it.
    unsafe {
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        libc::setrlimit(libc::RLIMIT_CORE, &none);
        libc::prctl(libc::PR_SET_DUMPABLE, 0);
    }
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let scratch = std::env::temp_dir();
    let listener = TcpListener::bind(listen).map_err(|e| format!("{listen}: {e}"))?;
    let converter = Converter::new(service, &program, &scratch)?;
    println!("The converter listens on {listen}. It keeps nothing.");
    converter.serve(listener);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shorter_edge_has_the_lines_and_nothing_grows() {
        let of = |w, h, lines| {
            let f = form(w, h, lines);
            (f.width, f.height)
        };
        assert_eq!(of(3840, 2160, 720), (1280, 720));
        assert_eq!(of(1080, 1920, 360), (360, 640));
        assert_eq!(of(320, 240, 720), (320, 240));
        assert_eq!(of(4096, 512, 720), (1920, 240));
    }

    #[test]
    fn boxes_are_read_whole_or_refused() {
        let mut mp4 = Vec::new();
        for (kind, n) in [(b"ftyp", 4), (b"moov", 100)] {
            mp4.extend_from_slice(&(8 + n as u32).to_be_bytes());
            mp4.extend_from_slice(kind);
            mp4.resize(mp4.len() + n, 7);
        }
        let (mut from, mut out) = (&mp4[..], Vec::new());
        assert_eq!(a_box(&mut from, &mut out).unwrap(), Some(*b"ftyp"));
        assert_eq!(a_box(&mut from, &mut out).unwrap(), Some(*b"moov"));
        assert_eq!(out, mp4);
        assert_eq!(a_box(&mut from, &mut out).unwrap(), None);
        assert!(a_box(&mut &mp4[..50], &mut Vec::new()).is_ok());
        assert!(a_box(&mut &[0xff; 20][..], &mut Vec::new()).is_err());
        assert!(a_box(&mut &[0; 20][..], &mut Vec::new()).is_err());
    }
}
