//! The sandbox with a bridge, on Linux.

use std::io::Read;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
use std::thread::spawn;
use std::time::Duration;

use super::*;
use crate::decoder;
use crate::media::Limits;

/// Pictures that are decoded ahead.
const AHEAD: usize = 6;

/// A person may watch for hours, so only the work of the processor ends it.
const PLAY: Limits = Limits {
    memory: 8 << 30,
    seconds: 60,
    cpu: 24 * 3600,
    file: 1 << 20,
    background: false,
};

/// The name of the socket to the video, in the folder of the decoder.
const DOOR: &str = "source";

/// Whether this computer can play in the window. `program` is the command
/// `drive`, which holds the bridge.
pub fn ready(program: &Path) -> bool {
    found(program).is_some()
        && decoder::has_tool("ffmpeg")
        && decoder::has_tool("ffprobe")
        && decoder::ready()
}

/// The whole path of a command that may be only a name on the search path:
/// the sandbox needs to know the file.
fn found(program: &Path) -> Option<PathBuf> {
    if program.components().count() > 1 {
        return program.is_file().then(|| program.into());
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|at| at.join(program))
        .find(|p| p.is_absolute() && p.is_file())
}

/// Copies one way until either end is gone, and then closes both.
fn pass(mut from: impl Read, mut to: impl std::io::Write, close: impl Fn()) {
    let _ = std::io::copy(&mut from, &mut to);
    close();
}

/// Joins two connections, both ways.
fn join(a: TcpStream, b: UnixStream) {
    let (Ok(a2), Ok(b2), Ok(a3), Ok(b3)) =
        (a.try_clone(), b.try_clone(), a.try_clone(), b.try_clone())
    else {
        return;
    };
    let close = move || {
        let _ = a3.shutdown(Shutdown::Both);
        let _ = b3.shutdown(Shutdown::Both);
    };
    let close = Arc::new(close);
    let other = close.clone();
    spawn(move || pass(a, b, || close()));
    spawn(move || pass(b2, a2, || other()));
}

/// Runs inside the sandbox: a decoder that reaches the socket in its folder
/// as an address of its own loopback. Gives the exit code of the decoder.
pub fn bridge(tool: &str, args: &[String]) -> Result<i32, String> {
    let say = |e: std::io::Error| format!("the bridge: {e}");
    let listener = TcpListener::bind("127.0.0.1:0").map_err(say)?;
    let here = listener.local_addr().map_err(say)?;
    spawn(move || {
        for conn in listener.incoming().flatten() {
            if let Ok(door) = UnixStream::connect(DOOR) {
                join(conn, door);
            }
        }
    });
    let place = |a: &String| match a.strip_prefix(SOURCE) {
        Some(path) => format!("http://{here}{path}"),
        None => a.clone(),
    };
    let status = Command::new(tool)
        .args(args.iter().map(place))
        .stdin(Stdio::null())
        .status()
        .map_err(say)?;
    Ok(status.code().unwrap_or(1))
}

/// One video that can be played from any place.
pub struct Reel {
    program: PathBuf,
    work: PathBuf,
    /// What follows the address, which the player checks.
    path: String,
    facts: Facts,
    /// The address takes a place behind it, and cannot be read around in.
    there: bool,
    stop: Arc<AtomicBool>,
    takes: std::sync::atomic::AtomicUsize,
}

impl Drop for Reel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // The listener wakes up and ends.
        let _ = UnixStream::connect(self.work.join(DOOR));
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

/// Folders of a window that ended without cleaning up: nobody answers there.
fn sweep(at: &Path) {
    for e in std::fs::read_dir(at).into_iter().flatten().flatten() {
        let ours = e.file_name().to_string_lossy().starts_with("reel-");
        if ours && UnixStream::connect(e.path().join(DOOR)).is_err() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

impl Reel {
    /// Opens the video at `url`, an address of [`crate::player`]. Its folder
    /// is made in `at`, and its pictures fit into `room`.
    pub fn open(program: &Path, at: &Path, url: &str, room: (u32, u32)) -> Result<Self, String> {
        let mut reel = Self::at(program, at, url)?;
        reel.facts = facts(&reel.describe()?, room)?;
        Ok(reel)
    }

    /// The same for a video that the server converts, at an address of
    /// [`crate::lent`].
    pub fn lent(program: &Path, at: &Path, url: &str, facts: Facts) -> Result<Self, String> {
        let mut reel = Self::at(program, at, url)?;
        (reel.facts, reel.there) = (facts, true);
        Ok(reel)
    }

    fn at(program: &Path, at: &Path, url: &str) -> Result<Self, String> {
        let rest = url.strip_prefix("http://").ok_or("no local address")?;
        let (host, path) = rest.split_once('/').ok_or("no local address")?;
        let host: std::net::SocketAddr = host.parse().map_err(|_| "no local address")?;
        if !host.ip().is_loopback() {
            return Err("no local address".into());
        }
        sweep(at);
        let work = at.join(format!("reel-{}", &drive_archive::Id::random().hex()[..12]));
        let say = |e: std::io::Error| format!("{}: {e}", work.display());
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&work)
            .map_err(say)?;
        let stop = Arc::<AtomicBool>::default();
        let reel = Reel {
            program: found(program).ok_or("the drive command is missing")?,
            work: work.clone(),
            path: format!("/{path}"),
            facts: Facts::of_sound(0.),
            there: false,
            stop: stop.clone(),
            takes: Default::default(),
        };
        let door = UnixListener::bind(work.join(DOOR)).map_err(say)?;
        spawn(move || {
            for conn in door.incoming().flatten() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(out) = TcpStream::connect(host) {
                    join(out, conn);
                }
            }
        });
        Ok(reel)
    }

    pub fn facts(&self) -> Facts {
        self.facts
    }

    fn run(&self, tool: &str, args: Vec<String>, limits: Limits) -> Result<Child, String> {
        let source = |a: String| match a.strip_prefix(SOURCE) {
            Some(place) => format!("{SOURCE}{}{place}", self.path),
            None => a,
        };
        let mut all = vec!["play-bridge".to_string(), decoder::tool(tool), "--".into()];
        all.extend(args.into_iter().map(source));
        let program = self.program.to_string_lossy();
        decoder::start(&self.work, &program, &all, limits, None, Stdio::null())
    }

    /// Makes a stream of fragmented MP4 from a place on, on its output.
    pub(crate) fn encode(&self, at: f64, to: &super::Form) -> Result<Child, String> {
        self.run(
            "ffmpeg",
            super::form_args(&self.facts, at.max(0.), to),
            PLAY,
        )
    }

    fn describe(&self) -> Result<Value, String> {
        let entries = "stream=codec_type,codec_name,width,height,avg_frame_rate,r_frame_rate,\
                       sample_aspect_ratio,color_transfer:stream_disposition=attached_pic:\
                       stream_side_data=rotation:format=duration";
        let args = ["-v", "error", "-show_entries", entries, "-of", "json"];
        let args = args.into_iter().chain([SOURCE]).map(String::from).collect();
        let limits = Limits {
            memory: PLAY.memory,
            ..crate::media::STILL
        };
        let child = self.run("ffprobe", args, limits)?;
        let out = crate::media::finish(child, limits, &|| self.stop.load(Ordering::Relaxed))?;
        serde_json::from_slice(&out).map_err(|_| "the decoder gave no description".into())
    }

    /// Decodes from a place on, until the end or until the take is dropped.
    pub fn start(&self, at: f64) -> Result<Take, String> {
        let f = self.facts;
        let n = self.takes.fetch_add(1, Ordering::Relaxed);
        let gate = Arc::new(Gate {
            alone: !f.pictures,
            ..Gate::default()
        });
        let sound = Arc::<Sound>::default();
        let name = format!("sound-{n}");
        if f.sound {
            let place = self.work.join(&name);
            let ear = UnixListener::bind(&place).map_err(|e| format!("the sound: {e}"))?;
            ear.set_nonblocking(true).map_err(|e| e.to_string())?;
            let (gate, sound) = (gate.clone(), sound.clone());
            spawn(move || {
                hear(&ear, &gate, &sound);
                sound.over.store(true, Ordering::SeqCst);
                let _ = std::fs::remove_file(place);
            });
        }
        let args = args(&f, at.max(0.), self.there, &format!("unix:/work/{name}"));
        let mut child = self.run("ffmpeg", args, PLAY).inspect_err(|_| {
            gate.stop.store(true, Ordering::Relaxed);
        })?;
        let mut out = child.stdout.take().ok_or("the decoder has no output")?;
        // SAFETY: a plain call on a pipe that is open. A smaller pipe is only
        // slower.
        unsafe { libc::fcntl(out.as_raw_fd(), libc::F_SETPIPE_SZ, 1 << 20) };
        let (give, pictures) = sync_channel(AHEAD);
        let held = gate.clone();
        spawn(move || {
            let size = f.width as usize * f.height as usize * 4;
            for i in 0_u64.. {
                let mut bgra = vec![0; size];
                if out.read_exact(&mut bgra).is_err() {
                    break;
                }
                held.held.fetch_add(1, Ordering::Relaxed);
                let at = at.max(0.) + i as f64 / f.rate;
                if give.send(Picture { at, bgra }).is_err() {
                    break;
                }
            }
            held.over.store(true, Ordering::SeqCst);
        });
        Ok(Take {
            child,
            pictures,
            next: None,
            sound,
            gate,
        })
    }
}

/// Takes the sound of one run from its socket.
fn hear(ear: &UnixListener, gate: &Gate, sound: &Sound) {
    let mut conn = loop {
        // A short sound may be written whole before this looks, so the end is
        // read first.
        let over = gate.stop.load(Ordering::Relaxed) || gate.over.load(Ordering::SeqCst);
        match ear.accept() {
            Ok((c, _)) => break c,
            Err(_) if over => return,
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    if conn.set_nonblocking(false).is_err() {
        return;
    }
    let mut block = [0; 1 << 14];
    let mut have = 0;
    while let Ok(n) = conn.read(&mut block[have..]) {
        if n == 0 {
            return;
        }
        have += n;
        // Whole samples of both channels.
        let whole = have / 4 * 4;
        if !sound.add(&block[..whole], gate) {
            return;
        }
        block.copy_within(whole..have, 0);
        have -= whole;
    }
}

/// One run of the decoder. It ends when this is dropped.
pub struct Take {
    child: Child,
    pictures: Receiver<Picture>,
    next: Option<Picture>,
    sound: Arc<Sound>,
    gate: Arc<Gate>,
}

impl Drop for Take {
    fn drop(&mut self) {
        self.gate.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Take {
    pub fn look(&mut self, now: f64) -> Look {
        let mut look = Look::default();
        if self.gate.alone {
            let (waiting, comes, taken) = self.sound.state();
            // A little is ready before it begins, so that it does not stop
            // again at once.
            look.more = waiting > if comes { 0.25 } else { 0. };
            look.ended = !comes && waiting == 0.;
            look.nothing = look.ended && !taken;
            return look;
        }
        loop {
            if self.next.is_none() {
                match self.pictures.try_recv() {
                    Ok(p) => {
                        self.gate.held.fetch_sub(1, Ordering::Relaxed);
                        self.next = Some(p);
                    }
                    Err(TryRecvError::Empty) => return look,
                    Err(TryRecvError::Disconnected) => {
                        look.ended = true;
                        return look;
                    }
                }
            }
            if self.next.as_ref().is_some_and(|p| p.at > now) {
                look.more = true;
                return look;
            }
            look.picture = self.next.take();
        }
    }

    pub fn sound(&self) -> Arc<Sound> {
        self.sound.clone()
    }
}
