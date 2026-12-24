//! Derivatives on a device: decoding under isolation, previews after an
//! upload, the worker that takes processing jobs, and the preview that a
//! client shows only after checking its binding.
//!
//! Decoders run as a separate process inside bubblewrap: no network, no
//! home, no keys, no credentials, only a scratch folder that holds the
//! verified plaintext, with limits on pixels, memory, CPU time, file size
//! and wall time. The daemon builds every invocation itself from a fixed
//! recipe; a job carries no command, path or URL.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use drive_archive::archive::Archive;
use drive_archive::catalog::VersionEntry;
use drive_archive::crypto::Identity;
use drive_archive::model::{caps, Manifest, ManifestSecret, SidecarContent};
use drive_archive::{Digest, Id};
use drive_client::content::{extract_for, Extract, Fragment, CONTENT_INDEX, INDEX};
use drive_client::media::{
    beside_previews, outdated as badly_made, recipe, recipe_for, role_pixels, ProxyIndex, Recipe,
    ScrubSheet, IMAGE_PREVIEWS, PDF_PREVIEWS, PIECE_BYTES, PROXY, PROXY_LOW, PROXY_LOW_PIECE,
    PROXY_PIECE, SCRUB, VIDEO_POSTER, VIDEO_PROXY, VIDEO_PROXY_LOW, VIDEO_SCRUB,
};
use drive_client::{Session, SourceHasher};
use drive_protocol::job::JobDetails;
use drive_remote::media_job;
use serde_json::{json, Value};

use crate::daemon::{free_bytes, Daemon};
use crate::journal::{Journal, Meta};
use crate::schedule::JobMeter;
use crate::{extract, hardware, pdf, proxy, raw, scrub};

const BWRAP: &str = "/usr/bin/bwrap";
const FFMPEG: &str = "/usr/bin/ffmpeg";
const FFPROBE: &str = "/usr/bin/ffprobe";
/// The largest image that a decoder may open.
pub const MAX_PIXELS: u64 = 200_000_000;
/// The largest input of an image decoder.
const MAX_IMAGE: u64 = 2 << 30;
/// The largest preview that a decoder may leave.
const MAX_STILL: u64 = 16 << 20;
/// What stays free on the disk that holds the scratch folder.
const SPARE_DISK: u64 = 1 << 30;
/// How often an idle client looks for the jobs that it made itself.
const OWN_WORK_EVERY: Duration = Duration::from_secs(300);

/// The bounds of one decoder run.
#[derive(Clone, Copy)]
pub struct Limits {
    pub memory: u64,
    /// Wall time.
    pub seconds: u64,
    /// Processor time over all threads.
    pub cpu: u64,
    pub file: u64,
    /// Gives way to everything else on the computer.
    pub background: bool,
}

pub const STILL: Limits = Limits {
    memory: 4 << 30,
    seconds: 60,
    cpu: 60,
    file: 512 << 20,
    background: false,
};

/// Media work is off when DRIVE_MEDIA=off, as on a client without
/// decoders; its uploads then create jobs.
pub fn media_enabled() -> bool {
    std::env::var("DRIVE_MEDIA")
        .map(|v| v != "off")
        .unwrap_or(true)
        && Path::new(FFMPEG).exists()
        && sandbox().is_some()
}

/// Whether a sandbox can be made here, and whether it has a /proc of its own.
/// A container hides parts of /proc, and then the system lets nobody mount
/// another one; the decoders do without it. The answer yes stays; a no is
/// asked again after a minute, so that a job never fails for want of it.
fn sandbox() -> Option<bool> {
    static WORKS: OnceLock<bool> = OnceLock::new();
    static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
    if let Some(proc) = WORKS.get() {
        return Some(*proc);
    }
    if !Path::new(BWRAP).exists() {
        return None;
    }
    let mut failed = FAILED.lock().expect("sandbox");
    if failed.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
        return None;
    }
    let works = |proc: bool| {
        Command::new(BWRAP)
            .args(["--unshare-all", "--die-with-parent", "--clearenv"])
            .args(["--ro-bind", "/usr", "/usr"])
            .args(["--symlink", "usr/lib", "/lib"])
            .args(["--symlink", "usr/lib64", "/lib64"])
            .args(["--dev", "/dev"])
            .args(if proc { &["--proc", "/proc"][..] } else { &[] })
            .arg("/usr/bin/true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    match [true, false].into_iter().find(|p| works(*p)) {
        Some(proc) => Some(*WORKS.get_or_init(|| proc)),
        None => {
            if failed.is_none() {
                eprintln!(
                    "worker: no sandbox can be made here, so this computer makes no previews"
                );
            }
            *failed = Some(Instant::now());
            None
        }
    }
}

/// The scratch folder of decoders. It is emptied at every start, so that
/// output of a crashed run does not survive it.
pub fn scratch_root(state: &Path) -> PathBuf {
    state.join("scratch")
}

pub fn clean_scratch(state: &Path) {
    let root = scratch_root(state);
    let _ = fs::remove_dir_all(&root);
    let _ = fs::create_dir_all(&root);
}

/// Runs a decoder inside the sandbox with `work` as its only writable
/// folder, mounted at /work, and gives what it wrote to its output.
pub(crate) fn sandboxed(
    work: &Path,
    program: &str,
    args: &[String],
    limits: Limits,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<u8>, String> {
    finish(
        start(work, program, args, limits, None, Stdio::null())?,
        limits,
        stop,
    )
}

/// Starts a program inside the sandbox. One that gets the devices of a
/// graphics chip reads no file of a person.
pub(crate) fn start(
    work: &Path,
    program: &str,
    args: &[String],
    limits: Limits,
    chip: Option<&[&str]>,
    input: Stdio,
) -> Result<Child, String> {
    let mut cmd = Command::new(BWRAP);
    cmd.args([
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--symlink",
        "usr/bin",
        "/bin",
        // Only links, by which Debian and Ubuntu find some libraries of
        // FFmpeg.
        "--ro-bind-try",
        "/etc/alternatives",
        "/etc/alternatives",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
    ]);
    if sandbox() == Some(true) {
        cmd.args(["--proc", "/proc"]);
    }
    for d in chip.into_iter().flatten() {
        cmd.args(["--dev-bind", d, d]);
    }
    if chip.is_some_and(|c| !c.is_empty()) {
        // The driver looks up its chip there.
        cmd.args(["--ro-bind", "/sys", "/sys"]);
    }
    // This program itself reads some files; it can be anywhere.
    let program = if program.starts_with("/usr/") {
        program
    } else {
        cmd.args(["--ro-bind", program, "/reader"]);
        "/reader"
    };
    cmd.arg("--bind")
        .arg(work)
        .args(["/work", "--chdir", "/work", program])
        .args(args)
        .env_clear()
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // A driver reserves far more addresses than memory, so there the memory
    // that can be written counts.
    let memory = if chip.is_some() {
        libc::RLIMIT_DATA
    } else {
        libc::RLIMIT_AS
    };
    // The limits that an owner device set for a worker.
    let most = crate::worker::memory().map_or(limits.memory, |m| m.min(limits.memory));
    let cores = crate::worker::cores().map(some_cores);
    // SAFETY: setrlimit, sched_setaffinity and setpriority are plain system calls; the closure
    // allocates nothing.
    unsafe {
        cmd.pre_exec(move || {
            let lim = |res, v: u64| {
                let r = libc::rlimit {
                    rlim_cur: v,
                    rlim_max: v,
                };
                libc::setrlimit(res, &r);
            };
            lim(memory, most);
            if let Some(set) = &cores {
                libc::sched_setaffinity(0, std::mem::size_of_val(set), set);
            }
            lim(libc::RLIMIT_CPU, limits.cpu);
            lim(libc::RLIMIT_FSIZE, limits.file);
            lim(libc::RLIMIT_NOFILE, 256);
            if limits.background {
                libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            }
            Ok(())
        });
    }
    cmd.spawn()
        .map_err(|e| format!("cannot start the decoder: {e}"))
}

/// The first `n` of the processors that this process may use.
fn some_cores(n: u64) -> libc::cpu_set_t {
    // SAFETY: the sets are plain bits of the size that is named.
    unsafe {
        let (mut mine, mut some): (libc::cpu_set_t, libc::cpu_set_t) =
            (std::mem::zeroed(), std::mem::zeroed());
        libc::sched_getaffinity(0, std::mem::size_of_val(&mine), &mut mine);
        let mut left = n;
        for cpu in 0..libc::CPU_SETSIZE as usize {
            if left > 0 && libc::CPU_ISSET(cpu, &mine) {
                libc::CPU_SET(cpu, &mut some);
                left -= 1;
            }
        }
        if left == n {
            mine
        } else {
            some
        }
    }
}

/// The most that a decoder may write to its output.
const MAX_OUTPUT: u64 = 16 << 20;

/// Waits for a decoder within its time, and gives its output.
pub(crate) fn finish(
    child: Child,
    limits: Limits,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<u8>, String> {
    match gather(child, limits, MAX_OUTPUT, stop)? {
        (out, false) => Ok(out),
        (_, true) => Err("the decoder wrote more than it may".into()),
    }
}

/// Waits for a decoder within its time, and gives the first `most` bytes of
/// its output, and whether there was more. One that writes more is ended.
pub(crate) fn gather(
    mut child: Child,
    limits: Limits,
    most: u64,
    stop: &dyn Fn() -> bool,
) -> Result<(Vec<u8>, bool), String> {
    // Read beside it: a full pipe would hold it up for ever.
    let out = child.stdout.take().map(|so| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = so.take(most + 1).read_to_end(&mut out);
            out
        })
    });
    let deadline = Instant::now() + Duration::from_secs(limits.seconds);
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if Instant::now() > deadline || stop() => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(if stop() {
                    "the work was stopped".into()
                } else {
                    "the decoder ran out of time and was stopped".into()
                });
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let mut out = out.and_then(|t| t.join().ok()).unwrap_or_default();
    // It ends by itself once nobody reads on.
    let more = out.len() as u64 > most;
    out.truncate(most as usize);
    if !status.success() && !more {
        return Err(format!("the decoder failed ({status})"));
    }
    Ok((out, more))
}

/// What a decoder left at `path`. The decoder read hostile bytes, so this is
/// a plain file of bounded size, and never a link to a file outside.
pub(crate) fn left(path: &Path, most: u64) -> Result<Vec<u8>, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| e.to_string())?;
    let m = file.metadata().map_err(|e| e.to_string())?;
    if !m.is_file() || m.len() > most {
        return Err("the decoder left something else than a picture".into());
    }
    let mut bytes = Vec::new();
    file.take(most)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

pub fn ffmpeg(
    work: &Path,
    args: &[String],
    limits: Limits,
    stop: &dyn Fn() -> bool,
) -> Result<(), String> {
    sandboxed(work, FFMPEG, args, limits, stop).map(|_| ())
}

/// The streams and the container of a file, as FFprobe tells them.
pub fn inspect(work: &Path, file: &str, stop: &dyn Fn() -> bool) -> Result<Value, String> {
    let ask = |more: &str| {
        let args = [
            "-v",
            "error",
            "-show_entries",
            &format!(
                "stream=index,codec_type,codec_name,width,height,pix_fmt,color_transfer:\
                 stream_disposition=attached_pic,default:format=duration{more}"
            ),
            "-of",
            "json",
            &format!("/work/{file}"),
        ]
        .map(String::from);
        sandboxed(work, FFPROBE, &args, STILL, stop)
    };
    // An older FFprobe knows no groups and refuses the question.
    let out = ask(":stream_group=index,type:stream_group_disposition=default:\
         stream_group_component=coded_width,coded_height")
    .or_else(|e| if stop() { Err(e) } else { ask("") })?;
    serde_json::from_slice(&out).map_err(|_| "the decoder gave no description".into())
}

/// The picture of a file for a filter of FFmpeg: its name there, and whether
/// it can be transparent. Phones store a photo as a grid of tiles, which is
/// a group of streams.
fn picture(described: &Value) -> Result<(String, bool), String> {
    let first = |list: &Value, is: &dyn Fn(&Value) -> bool| {
        let list: Vec<Value> = list.as_array().into_iter().flatten().cloned().collect();
        let mut fit = list.into_iter().filter(|x| is(x)).collect::<Vec<_>>();
        let main = fit.iter().position(|x| x["disposition"]["default"] == 1);
        (!fit.is_empty()).then(|| fit.swap_remove(main.unwrap_or(0)))
    };
    if let Some(g) = first(&described["stream_groups"], &|g| g["type"] == "Tile Grid") {
        let c = &g["components"][0];
        let edge = |k: &str| c[k].as_u64().unwrap_or(0);
        within(edge("coded_width"), edge("coded_height"))?;
        return Ok((format!("0:g:{}", g["index"]), false));
    }
    let v = first(&described["streams"], &|s| {
        s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1
    })
    .ok_or("the decoder found no picture")?;
    let edge = |k: &str| v[k].as_u64().unwrap_or(0);
    within(edge("width"), edge("height"))?;
    let format = v["pix_fmt"].as_str().unwrap_or("");
    let clear = ["yuva", "gbrap", "ya", "vuya", "ayuv"]
        .iter()
        .any(|p| format.starts_with(p))
        || ["rgba", "bgra", "argb", "abgr", "pal8"]
            .iter()
            .any(|p| format.contains(p));
    Ok((format!("0:{}", v["index"]), clear))
}

/// Whether this computer has what a recipe needs beside FFmpeg.
pub(crate) fn can_make(r: Recipe, name: &[u8]) -> bool {
    if r == CONTENT_INDEX {
        return extract_for(name).is_some_and(extract::able);
    }
    r != PDF_PREVIEWS || pdf::available()
}

/// Whether the file itself is the reason that it has no preview.
fn never(e: &str) -> bool {
    [raw::NO_PICTURE, pdf::NO_PAGE].contains(&e)
}

/// Whether a recipe is the previews of a file, which its uploading device
/// makes at once, and not one of the jobs that can take long.
fn is_previews(r: Recipe) -> bool {
    [IMAGE_PREVIEWS, PDF_PREVIEWS, VIDEO_POSTER].contains(&r)
}

fn within(w: u64, h: u64) -> Result<(), String> {
    if w == 0 || h == 0 || w.saturating_mul(h) > MAX_PIXELS {
        return Err(format!(
            "a picture of {w} by {h} pixels is outside the decoder limits"
        ));
    }
    Ok(())
}

/// The width and height of the picture of a file, within the limits.
pub fn dimensions(described: &Value) -> Result<(u64, u64), String> {
    let v = proxy::video(described).ok_or("the decoder found no picture")?;
    let (w, h) = (
        v["width"].as_u64().unwrap_or(0),
        v["height"].as_u64().unwrap_or(0),
    );
    within(w, h)?;
    Ok((w, h))
}

/// Makes the still derivatives of a recipe from the verified plaintext in
/// `work/in`.
pub(crate) fn stills(
    work: &Path,
    name: &str,
    r: Recipe,
    roles: &[&str],
    stop: &dyn Fn() -> bool,
) -> Result<Vec<(String, SidecarContent)>, String> {
    if r == IMAGE_PREVIEWS && raw::is_raw(name) {
        let (from, to) = (work.join("in"), work.join("picture"));
        raw::picture(&from, &to, MAX_PIXELS, stop)?;
        fs::rename(&to, &from).map_err(|e| e.to_string())?;
    }
    if r == PDF_PREVIEWS {
        pdf::first_page(work, stop)?;
    }
    let described = inspect(work, "in", stop)?;
    if r == IMAGE_PREVIEWS
        && described.get("stream_groups").is_none()
        && proxy::video(&described).is_some_and(|v| v["codec_name"] == "hevc")
    {
        return Err("pictures in HEIC need FFmpeg 8.1 or later on this computer".into());
    }
    let (input, clear) = picture(&described)?;
    // JPEG has no transparency, which would turn black.
    let flat = if clear {
        "format=rgba,split[a][b];[a]drawbox=t=fill:c=white:replace=1[white];\
         [white][b]overlay=format=rgb,"
    } else {
        ""
    };
    let mut out = Vec::new();
    for &role in roles {
        let px = role_pixels(role);
        let name = format!("{role}.jpg");
        let mut args: Vec<String> = ["-loglevel", "error", "-nostdin", "-y"]
            .map(String::from)
            .to_vec();
        if r.id == "video-poster" {
            args.extend(["-ss".into(), "1".into()]);
        }
        args.extend([
            // One decoder for each of many tiles: threads of their own would
            // take more memory than the limit.
            "-threads".into(),
            if input.contains('g') { "1" } else { "0" }.into(),
            "-i".into(),
            "/work/in".into(),
            "-map_metadata".into(),
            "-1".into(),
            "-filter_complex".into(),
            format!(
                "[{input}]{flat}scale='min(iw,{px})':'min(ih,{px})':\
                 force_original_aspect_ratio=decrease[out]"
            ),
            "-map".into(),
            "[out]".into(),
            "-frames:v".into(),
            "1".into(),
            "-c:v".into(),
            "mjpeg".into(),
            "-q:v".into(),
            "4".into(),
            "-f".into(),
            "image2".into(),
            format!("/work/{name}"),
        ]);
        let made =
            ffmpeg(work, &args, STILL, stop).and_then(|_| left(&work.join(&name), MAX_STILL));
        // A video shorter than a second has its poster at the start.
        let bytes = match made {
            Ok(b) if !b.is_empty() => b,
            _ if r.id == "video-poster" => {
                let start = args.iter().position(|a| a == "-ss").unwrap();
                args.drain(start..start + 2);
                ffmpeg(work, &args, STILL, stop)?;
                left(&work.join(&name), MAX_STILL)?
            }
            Ok(_) => return Err("the decoder wrote nothing".into()),
            Err(e) => return Err(e),
        };
        let (width, height) = dimensions(&inspect(work, &name, stop)?)?;
        out.push((
            role.to_string(),
            SidecarContent {
                content_type: "image/jpeg".into(),
                width,
                height,
                payload: bytes,
            },
        ));
    }
    Ok(out)
}

/// A folder for one run, removed with the plaintext in it at the end.
pub(crate) struct Work(pub(crate) PathBuf);

impl Work {
    pub(crate) fn new(scratch: &Path) -> Result<Self, String> {
        let dir = scratch.join(Id::random().hex());
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(Self(dir))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn private_file(path: &Path) -> Result<fs::File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())
}

/// Copies a local file into the scratch folder when it is still the file
/// that was uploaded.
fn copy_source(
    source: &Path,
    digest: &Digest,
    to: &Path,
    stop: &dyn Fn() -> bool,
) -> Result<bool, String> {
    let Ok(mut from) = fs::File::open(source) else {
        return Ok(false);
    };
    let mut out = private_file(to)?;
    let mut h = SourceHasher::new(1 << 20);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if stop() {
            return Err("the work was stopped".into());
        }
        let n = from.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    if h.finish().file_digest == *digest {
        return Ok(true);
    }
    let _ = fs::remove_file(to);
    Ok(false)
}

pub(crate) fn has_caps(s: &Session, need: u64) -> bool {
    s.history.head().is_some_and(|h| {
        h.state.capabilities(
            s.state.device(),
            &s.keys.device.public(),
            h.number,
            (s.clock)(),
        ) & need
            == need
    })
}

/// A job that this device holds the lease of, with what it needs to read
/// the source without the session.
struct Taken {
    job: String,
    epoch: u64,
    lease: Duration,
    key: Digest,
    recipe: Recipe,
    vault: Id,
    name: String,
    version: VersionEntry,
    manifest: Manifest,
    secret: ManifestSecret,
    version_key: Identity,
}

impl Daemon {
    /// The note that a version has no picture for a preview.
    fn without_picture(v: &VersionEntry) -> String {
        format!("no picture {}", v.version_id.hex())
    }

    pub(crate) fn scratch(&self) -> PathBuf {
        scratch_root(&self.paths.state)
    }

    fn with_session<T>(&self, f: impl FnOnce(&Session) -> Result<T, String>) -> Result<T, String> {
        f(&*self.last()?)
    }

    /// Waits a moment until no plaintext is left in the scratch folder: the
    /// work on previews ends by itself when the device locks.
    pub(crate) fn scratch_empties(&self) {
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end
            && fs::read_dir(self.scratch()).is_ok_and(|mut d| d.next().is_some())
        {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Works on the uploads whose previews are due, beside the transfers.
    /// The entry stays through a lock, an absent service and a restart.
    pub(crate) fn previews_due(self: &Arc<Self>) {
        let due = |me: &Self| me.journal().previews_due().ok().flatten();
        if self.last().is_err()
            || *self.previews_at.lock().expect("previews") > Instant::now()
            || due(self).is_none()
        {
            return;
        }
        self.beside("previews", move |me| {
            while let Some((job, manifest, sealed)) = due(me) {
                let made = me
                    .read_keys(|k| k.journal_key())
                    .and_then(|key| Journal::unseal::<Meta>(&key, &sealed))
                    .and_then(|meta| me.derivatives_after_upload(&manifest, &meta));
                if let Err(e) = &made {
                    eprintln!("previews of job {job}: {e}");
                    *me.previews_at.lock().expect("previews") =
                        Instant::now() + Self::backoff().delay(4, None);
                    if me.last().is_err() || e == crate::held::AWAY {
                        return;
                    }
                }
                let _ = me.journal().previews_tried(job, made.is_ok());
                if made.is_err() {
                    return;
                }
            }
        });
    }

    /// Once after an update, asks for new previews of the pictures whose
    /// earlier ones are no longer good.
    pub(crate) fn remake_due(self: &Arc<Self>) {
        let due = |me: &Self| me.note("previews") != json!(IMAGE_PREVIEWS.version);
        if !media_enabled()
            || self.last().is_err()
            || *self.remake_at.lock().expect("remake") > Instant::now()
        {
            return;
        }
        *self.remake_at.lock().expect("remake") = Instant::now() + Duration::from_secs(3600);
        if due(self) {
            self.beside("remake", move |me| match me.ask_for_previews("/", true) {
                Ok(_) => {
                    let _ = me.set_note("previews", &json!(IMAGE_PREVIEWS.version));
                }
                Err(e) => eprintln!("new previews for earlier pictures: {e}"),
            });
        }
    }

    /// After an upload: the uploading client makes the stills when it can,
    /// from the local source checked against the version's digest;
    /// otherwise it creates a job so that the work survives it closing. The
    /// scrub sheet and the streaming copies of a video always are jobs, because
    /// they can take long.
    pub(crate) fn derivatives_after_upload(
        &self,
        manifest: &Digest,
        meta: &Meta,
    ) -> Result<(), String> {
        let found = self.reading(|s, _| {
            let Some((name, v)) = s.catalog.nodes.values().find_map(|n| {
                n.versions
                    .iter()
                    .find(|v| &v.manifest_digest == manifest)
                    .map(|v| (n.name.clone(), v.clone()))
            }) else {
                return Ok(None);
            };
            let (digest, content_type, size) = s.version_facts(&v).map_err(|e| e.message)?;
            let derive = has_caps(s, caps::DERIVE);
            let recipe = recipe_for(&name, &content_type);
            let mut beside = beside_previews(&name, &content_type).to_vec();
            let mut how = extract_for(&name);
            // The source of a video is large and stays for its other jobs.
            if !beside.is_empty() && how.take().is_some() {
                beside.push(CONTENT_INDEX);
            }
            Ok(Some((v, recipe, beside, how, digest, size, derive)))
        })?;
        let Some((v, recipe, beside, how, digest, size, derive)) = found else {
            return Ok(());
        };
        // A staging file of the mount is sealed and goes. The device that finds
        // the request makes these then, which may be this one.
        let plain = !meta.is_sealed();
        if let Some(how) = how {
            let own = derive && plain;
            self.index_after_upload(&v, how, &digest, size, own, Path::new(&meta.source))?;
        }
        let Some(r) = recipe else {
            return Ok(());
        };
        let able = media_enabled() && derive && plain && can_make(r, meta.name.as_bytes());
        let stop = || self.is_locked();
        let (mut made, mut none) = (None, None);
        if able {
            let source = Path::new(&meta.source);
            made = (|| {
                let work = Work::new(&self.scratch())?;
                self.room_for(r, size, 0)?;
                if !copy_source(source, &digest, &work.0.join("in"), &stop)? {
                    return Err("the source changed".into());
                }
                stills(&work.0, &meta.name, r, r.roles, &stop)
            })()
            .map_err(|e: String| {
                eprintln!("previews of an upload: {e}");
                none = never(&e).then_some(e);
            })
            .ok();
            if let Some(why) = none {
                // No other device finds one either.
                return self.set_note(&Self::without_picture(&v), &json!(why));
            }
            if made.is_none() && stop() {
                return Err(crate::held::LOCKED.into());
            }
        }
        self.reading(|s, remote| {
            match &made {
                Some(made) => {
                    let job_key = media_job(&v, r).key();
                    let records = made
                        .iter()
                        .map(|(role, c)| s.seal_sidecar(&v, r, role, job_key, c))
                        .collect();
                    remote
                        .publish_sidecars(s.state.vault(), records)
                        .map_err(|e| e.message)?;
                }
                None => {
                    remote
                        .request_derivatives(s, &v, r)
                        .map_err(|e| e.message)?;
                }
            }
            for p in &beside {
                remote
                    .request_derivatives(s, &v, *p)
                    .map_err(|e| e.message)?;
            }
            Ok(())
        })?;
        if able && !beside.is_empty() {
            // This device makes them when no transfer runs, from the file
            // that is still here.
            self.sources
                .lock()
                .expect("sources")
                .insert(v.version_id, PathBuf::from(&meta.source));
            *self.own_work.lock().expect("own work") = Instant::now();
            self.wake();
        }
        Ok(())
    }

    /// Extracts the fields of an uploaded file for the search, or leaves that
    /// to a job when this device cannot.
    fn index_after_upload(
        &self,
        v: &VersionEntry,
        how: Extract,
        digest: &Digest,
        size: u64,
        derive: bool,
        source: &Path,
    ) -> Result<(), String> {
        let stop = || self.is_locked();
        let able = media_enabled() && derive && extract::able(how);
        let made = (|| {
            if !able {
                return Err(String::new());
            }
            let work = Work::new(&self.scratch())?;
            self.room_for(CONTENT_INDEX, size, 0)?;
            if how != Extract::Tags && size > extract::LARGEST {
                return Ok(Fragment::default());
            }
            if !copy_source(source, digest, &work.0.join("in"), &stop)? {
                return Err("the source changed".into());
            }
            extract::fragment(&work.0, how, &stop)
        })();
        if stop() {
            return Err(crate::held::LOCKED.into());
        }
        self.reading(|s, remote| {
            let done = match &made {
                Ok(f) => {
                    let key = media_job(v, CONTENT_INDEX).key();
                    let record = s.seal_sidecar(v, CONTENT_INDEX, INDEX, key, &f.sidecar());
                    remote.publish_sidecars(s.state.vault(), vec![record])
                }
                Err(_) => remote.request_derivatives(s, v, CONTENT_INDEX).map(|_| ()),
            };
            done.map_err(|e| e.message)
        })?;
        self.index_changed();
        Ok(())
    }

    /// Asks for the previews of every picture and video below a folder, and
    /// for the scrub sheet and the streaming copies of every video, and makes the missing ones on
    /// this device, together with all other derivatives that wait for a
    /// device, such as those that a browser asked for. Asking again for what
    /// exists changes nothing.
    pub fn make_previews(self: &Arc<Self>, path: &str) -> Result<Value, String> {
        self.ask_for_previews(path, false)
    }

    /// With `outdated`, only what has a result that is no longer good.
    fn ask_for_previews(self: &Arc<Self>, path: &str, outdated: bool) -> Result<Value, String> {
        if !media_enabled() {
            return Err("this computer makes no previews: bubblewrap or FFmpeg is missing".into());
        }
        // Asked for one by one, so that the session stays free between them.
        let wanted = self.reading(|s, _| {
            if !has_caps(s, caps::READ | caps::DERIVE | caps::CONTRIBUTE) {
                return if outdated {
                    Ok(Vec::new())
                } else {
                    Err("this device may not make previews in this vault".into())
                };
            }
            let start = s.resolve(path).map_err(|e| e.message)?;
            let c = &s.catalog;
            let mut wanted = Vec::new();
            let mut open = vec![&*c.nodes[&start]];
            while let Some(n) = open.pop() {
                if n.trashed.is_some() || n.purged || n.is_system() {
                    continue;
                }
                open.extend(c.children(n.id));
                let Some(v) = n.current_version() else {
                    continue;
                };
                let beside = beside_previews(&n.name, "").iter().copied();
                for r in recipe_for(&n.name, "").into_iter().chain(beside) {
                    if !outdated || r.shown_from < r.version {
                        wanted.push((n.name.clone(), v.clone(), r));
                    }
                }
            }
            Ok(wanted)
        })?;
        // Those of a kind that this computer cannot make are told apart.
        let all = wanted.len();
        let wanted: Vec<_> = wanted.into_iter().filter(|w| can_make(w.2, &w.0)).collect();
        let (mut done, mut failed, mut asked) = (0, 0, 0);
        for (name, v, r) in &wanted {
            if is_previews(*r) {
                // The uploading device made its previews without a job.
                let have = self.reading(|s, remote| {
                    let records = remote
                        .sidecars(s.state.vault(), v.version_id, Some("thumbnail"))
                        .map_err(|e| e.message)?;
                    let best = s.best_sidecar(&records, v, "thumbnail");
                    Ok(best.map(|(o, _)| !badly_made(name, &o.sidecar)))
                })?;
                if have == Some(true) || (outdated && have.is_none()) {
                    done += 1;
                    continue;
                }
            }
            asked += 1;
            let job = self
                .reading(|s, remote| remote.request_derivatives(s, v, *r).map_err(|e| e.message))?;
            match job.state.as_str() {
                "done" => done += 1,
                "failed" => failed += 1,
                _ => {}
            }
        }
        let waiting = wanted.len() - done - failed;
        if waiting > 0 {
            self.catching_up.store(true, Ordering::SeqCst);
            *self.own_work.lock().expect("own work") = Instant::now();
            self.wake();
        }
        let videos = wanted.iter().filter(|w| w.2 == VIDEO_PROXY).count();
        Ok(
            json!({ "videos": videos, "pictures": wanted.iter().filter(|w| [IMAGE_PREVIEWS, PDF_PREVIEWS].contains(&w.2)).count(),
                   "needPoppler": all - wanted.len(),
                   "asked": asked, "ready": done, "waiting": waiting, "failed": failed }),
        )
    }

    /// Checks the size of a source and the space for it and its result.
    pub(crate) fn room_for(&self, r: Recipe, size: u64, result: u64) -> Result<(), String> {
        if [IMAGE_PREVIEWS, PDF_PREVIEWS].contains(&r) && size > MAX_IMAGE {
            return Err("the file is larger than a decoder may read".into());
        }
        if crate::worker::disk().is_some_and(|most| size.saturating_add(result) > most) {
            return Err("the work needs more disk than the owner allows".into());
        }
        let need = size.saturating_add(result).saturating_add(SPARE_DISK);
        match free_bytes(&self.scratch()) {
            Some(free) if free < need => {
                Err("the disk of this computer has too little space for the work".into())
            }
            _ => Ok(()),
        }
    }

    /// Starts one processing job when there is one, beside the scheduler
    /// and without holding the session. A headless worker takes every job
    /// that it may; another client only the long work for its own
    /// uploads.
    pub(crate) fn look_for_work(self: &Arc<Self>) {
        struct Working(Arc<Daemon>);
        impl Drop for Working {
            fn drop(&mut self) {
                self.0.working.store(false, Ordering::SeqCst);
            }
        }
        let every = self.worker.load(Ordering::Relaxed);
        if !media_enabled() || !self.has_session() || !self.may_begin() {
            return;
        }
        {
            let mut due = self.own_work.lock().expect("own work");
            if (!every && Instant::now() < *due) || self.working.swap(true, Ordering::SeqCst) {
                return;
            }
            *due = Instant::now() + OWN_WORK_EVERY;
        }
        let guard = Working(self.clone());
        std::thread::spawn(move || {
            let me = guard.0.clone();
            let catching_up = me.catching_up.load(Ordering::SeqCst);
            let r = me.work_one(every);
            drop(guard);
            if !matches!(r, Ok(true)) {
                me.kept_source.lock().expect("kept source").take();
            }
            match r {
                Ok(true) => {
                    *me.own_work.lock().expect("own work") = Instant::now();
                    me.wake();
                }
                Ok(false) if catching_up => me.catching_up.store(false, Ordering::SeqCst),
                Ok(false) => {}
                Err(e) => eprintln!("worker: {e}"),
            }
        });
    }

    /// Takes one offered job that this device may do, makes its derivatives
    /// and submits them. Returns true when it did a job.
    fn work_one(&self, every: bool) -> Result<bool, String> {
        let Some(t) = self.take_job(every)? else {
            return Ok(false);
        };
        self.count_job(t.recipe, None);
        crate::hooks::done("take");
        let r = self.work_on(&t);
        self.uncount_job();
        crate::hooks::done("work");
        r.map(|()| true)
    }

    fn work_on(&self, t: &Taken) -> Result<(), String> {
        let delay = crate::hook!("DRIVE_WORKER_DELAY_MS")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0u64);
        std::thread::sleep(Duration::from_millis(delay));
        let meter = JobMeter::new(self.line());
        let remote = self.metered_remote(meter.clone())?;
        let over = AtomicBool::new(false);
        let made = std::thread::scope(|scope| {
            // The lease is renewed during the work. When it is lost, or the
            // device locks, the work stops and its plaintext is removed.
            scope.spawn(|| {
                let mut renewed = Instant::now();
                let mut tried = renewed;
                while !over.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(100));
                    if self.is_locked() || renewed.elapsed() > t.lease || self.is_paused() {
                        meter.stop();
                        return;
                    }
                    if tried.elapsed() > t.lease / 3 {
                        tried = Instant::now();
                        if self
                            .device_remote()
                            .is_ok_and(|r| r.renew_lease(&t.job, t.epoch).is_ok())
                        {
                            renewed = tried;
                        }
                    }
                }
            });
            let made = self.make(t, &remote, &meter);
            over.store(true, Ordering::SeqCst);
            made
        });
        match made {
            // A stale lease loses: the result is discarded.
            Ok((records, pieces)) => {
                match remote.submit_result(&t.job, t.epoch, records, &pieces) {
                    Ok(_) => self.count_job(t.recipe, Some(true)),
                    Err(e) => eprintln!("worker: job {}: {}", t.job, e.message),
                }
                if t.recipe == CONTENT_INDEX {
                    self.index_changed();
                }
            }
            // The owner paused this worker: the job is for the next one.
            Err(_) if self.is_paused() && drive_remote::http::Meter::stopped(&*meter) => {
                self.uncount_job();
                eprintln!("worker: job {} is given back", t.job);
                let _ = self.device_remote()?.release_lease(&t.job, t.epoch);
            }
            Err(e) => {
                if drive_remote::http::Meter::stopped(&*meter) {
                    self.uncount_job();
                } else {
                    self.count_job(t.recipe, Some(false));
                }
                eprintln!("worker: job {} failed: {e}", t.job);
                if never(&e) {
                    self.set_note(&Self::without_picture(&t.version), &json!(e))?;
                }
                if !drive_remote::http::Meter::stopped(&*meter) {
                    let reason = self.with_session(|s| {
                        Ok(drive_archive::crypto::seal(
                            e.as_bytes(),
                            &[&s.keys.scope_access.recipient()],
                        ))
                    })?;
                    let _ = remote.fail_job(&t.job, t.epoch, &reason);
                }
            }
        }
        Ok(())
    }

    /// Claims the first offered job that this device may do.
    fn take_job(&self, every: bool) -> Result<Option<Taken>, String> {
        self.reading(|s, remote| {
            if !has_caps(s, caps::READ | caps::DERIVE) {
                if every {
                    eprintln!("worker: this device holds no read and derive grant");
                }
                return Ok(None);
            }
            let vault = s.state.vault();
            let mut after: Option<String> = None;
            loop {
                let page = remote
                    .job_offers(vault, after.as_deref())
                    .map_err(|e| e.message)?;
                // An older service knows no pages and gives the first one again.
                let last = page.last().map(|j| j.job_id.clone());
                if last.is_none() || last == after {
                    return Ok(None);
                }
                after = last;
                for offer in page {
                    let skip = |why: &str| {
                        if every {
                            eprintln!("worker: job {} skipped: {why}", offer.job_id)
                        }
                    };
                    // The creator signed the details and held contribute.
                    let Some(head) = s.history.head() else {
                        return Ok(None);
                    };
                    let Ok(creator) = Id::parse_hex(&offer.creator) else {
                        continue;
                    };
                    let others = every || self.catching_up.load(Ordering::SeqCst);
                    if !others && creator != s.state.device() {
                        continue;
                    }
                    let Some(key) = head.state.device_key(creator) else {
                        skip("the creator holds no grant");
                        continue;
                    };
                    if head
                        .state
                        .capabilities(creator, &key, head.number, (s.clock)())
                        & caps::CONTRIBUTE
                        == 0
                        || JobDetails::verify(&offer.details, &offer.signature, &key).is_err()
                    {
                        skip("the details are not signed by a contributing device");
                        continue;
                    }
                    let Ok(details) = JobDetails::decode(&offer.details) else {
                        continue;
                    };
                    if details.vault_id != vault {
                        continue;
                    }
                    let spec = match details.open_any(&s.scope_identities()) {
                        Ok(spec) => spec,
                        Err(e) => {
                            skip(&format!("the details do not open: {}", e.message));
                            continue;
                        }
                    };
                    // One of an earlier version is done with the present recipe.
                    let Some(r) = recipe(&spec.recipe)
                        .filter(|r| (r.shown_from..=r.version).contains(&spec.recipe_version))
                    else {
                        skip("unknown recipe");
                        continue;
                    };
                    if !others && is_previews(r) {
                        continue;
                    }
                    let Some((name, v)) = s.find_version(spec.source_version, spec.source_manifest)
                    else {
                        skip("the source version is not in the catalog");
                        continue;
                    };
                    if !self.may_do(r) {
                        skip("the owner leaves this kind of work to others");
                        continue;
                    }
                    if !can_make(r, &name) {
                        skip("it needs poppler-utils, which is not installed");
                        continue;
                    }
                    let m = s
                        .archive
                        .version_manifest(&v, &s.history)
                        .map_err(|e| e.message)?;
                    let version_key = s
                        .archive
                        .version_key(m, &s.device_keyring())
                        .map_err(|e| e.message)?;
                    let secret = m
                        .manifest
                        .open_secret(&version_key)
                        .map_err(|e| e.message)?;
                    // A streaming copy takes about as much as its source again.
                    let most = secret
                        .size
                        .saturating_mul(if is_previews(r) { 1 } else { 2 });
                    if crate::worker::disk().is_some_and(|d| most > d) {
                        skip("it needs more disk than the owner allows");
                        continue;
                    }
                    let manifest = m.manifest.clone();
                    let Some(lease) = remote.claim_lease(&offer.job_id).map_err(|e| e.message)?
                    else {
                        continue;
                    };
                    return Ok(Some(Taken {
                        job: offer.job_id.clone(),
                        epoch: lease.epoch,
                        lease: Duration::from_secs(
                            lease.expires_at.saturating_sub((s.clock)()).clamp(1, 600),
                        ),
                        key: spec.key(),
                        recipe: r,
                        vault,
                        name: String::from_utf8_lossy(&name).into_owned(),
                        version: v,
                        manifest,
                        secret,
                        version_key,
                    }));
                }
            }
        })
    }

    /// The results of a job: the records to submit, and the digests of the
    /// pieces that were published before them.
    fn make(
        &self,
        t: &Taken,
        remote: &drive_remote::RemoteStore,
        meter: &JobMeter,
    ) -> Result<(Vec<Vec<u8>>, Vec<Digest>), String> {
        let stop = || drive_remote::http::Meter::stopped(meter);
        let work = Work::new(&self.scratch())?;
        self.room_for(t.recipe, t.secret.size, 0)?;
        self.source_of(t, remote, &work.0.join("in"), &stop)?;
        let (quality, role, piece) = match t.recipe {
            VIDEO_PROXY => (proxy::STANDARD, PROXY, PROXY_PIECE),
            _ => (proxy::LOW, PROXY_LOW, PROXY_LOW_PIECE),
        };
        if t.recipe == CONTENT_INDEX {
            let how = extract_for(t.name.as_bytes()).ok_or(extract::NO_TEXT)?;
            let f = extract::fragment(&work.0, how, &stop)?;
            let record = self.with_session(|s| {
                Ok(s.seal_sidecar(&t.version, t.recipe, INDEX, t.key, &f.sidecar()))
            })?;
            return Ok((vec![record], Vec::new()));
        }
        if ![VIDEO_PROXY, VIDEO_PROXY_LOW].contains(&t.recipe) {
            let made = if t.recipe == VIDEO_SCRUB {
                vec![(SCRUB.to_string(), scrub::sheet(&work.0, &stop)?)]
            } else {
                stills(&work.0, &t.name, t.recipe, t.recipe.roles, &stop)?
            };
            let records = self.with_session(|s| {
                Ok(made
                    .iter()
                    .map(|(role, c)| s.seal_sidecar(&t.version, t.recipe, role, t.key, c))
                    .collect())
            })?;
            return Ok((records, Vec::new()));
        }
        let input = work.0.join("in");
        let described = inspect(&work.0, "in", &stop)?;
        let (mut width, mut height) = dimensions(&described)?;
        let plan = proxy::plan(&described, &t.name, t.secret.size, quality);
        let mut index = ProxyIndex {
            duration_ms: plan.duration_ms,
            pieces: Vec::new(),
        };
        if plan.how != proxy::How::Original {
            self.room_for(t.recipe, 0, plan.most_bytes(t.secret.size))?;
            let chip = match plan.how {
                proxy::How::Transcode => hardware::encoder(&self.scratch(), &stop),
                _ => None,
            };
            proxy::run(&work.0, &plan, t.secret.size, chip, &stop)?;
            // The source is not needed any more.
            let _ = fs::remove_file(&input);
            (width, height) = dimensions(&inspect(&work.0, proxy::OUT, &stop)?)?;
            let mut out = fs::File::open(work.0.join(proxy::OUT)).map_err(|e| e.to_string())?;
            loop {
                let mut payload = Vec::with_capacity(PIECE_BYTES);
                (&mut out)
                    .take(PIECE_BYTES as u64)
                    .read_to_end(&mut payload)
                    .map_err(|e| e.to_string())?;
                if payload.is_empty() {
                    break;
                }
                if stop() {
                    return Err("the work was stopped".into());
                }
                let length = payload.len() as u64;
                let content = SidecarContent {
                    content_type: "video/mp4".into(),
                    width,
                    height,
                    payload,
                };
                let record = self.with_session(|s| {
                    Ok(s.seal_sidecar(&t.version, t.recipe, piece, t.key, &content))
                })?;
                index.pieces.push((Digest::of(&record), length));
                remote
                    .publish_sidecars(t.vault, vec![record])
                    .map_err(|e| e.message)?;
            }
        }
        let content = SidecarContent {
            content_type: "video/mp4".into(),
            width,
            height,
            payload: index.encode(),
        };
        let record =
            self.with_session(|s| Ok(s.seal_sidecar(&t.version, t.recipe, role, t.key, &content)))?;
        Ok((vec![record], index.pieces.iter().map(|p| p.0).collect()))
    }

    /// Puts the verified source of a job at `to`: from the job before when it
    /// was of the same version, from the file that was uploaded when it is
    /// still here, or from the storage. A video has several jobs, and its
    /// source is kept for the next of them, until another version comes, no
    /// job waits or the device locks.
    fn source_of(
        &self,
        t: &Taken,
        remote: &drive_remote::RemoteStore,
        to: &Path,
        stop: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let version = t.version.version_id;
        {
            let mut kept = self.kept_source.lock().expect("kept source");
            match &*kept {
                Some((of, w)) if *of == version && fs::hard_link(w.0.join("in"), to).is_ok() => {
                    return Ok(())
                }
                _ => drop(kept.take()),
            }
        }
        let source = {
            let mut sources = self.sources.lock().expect("sources");
            sources.get(&version).cloned().inspect(|_| {
                // The fields for the search are the last job of a video.
                if t.recipe == CONTENT_INDEX {
                    sources.remove(&version);
                }
            })
        };
        let local = match source {
            Some(p) => copy_source(&p, &t.secret.file_digest, to, stop)?,
            None => false,
        };
        if !local {
            self.fetch_source(t, remote, to, stop)?;
        }
        if beside_previews(t.name.as_bytes(), "").len() > 1 && !stop() {
            let keep = Work::new(&self.scratch())?;
            if fs::hard_link(to, keep.0.join("in")).is_ok() {
                *self.kept_source.lock().expect("kept source") = Some((version, keep));
                if self.is_locked() {
                    self.kept_source.lock().expect("kept source").take();
                }
            }
        }
        Ok(())
    }

    /// Reads a version into the scratch folder, segment by segment, each
    /// verified before it is written and the whole file after.
    fn fetch_source(
        &self,
        t: &Taken,
        remote: &drive_remote::RemoteStore,
        to: &Path,
        stop: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let source = remote.source_of(t.vault).map_err(|e| e.message)?;
        let mut out = private_file(to)?;
        let mut h = SourceHasher::new(1 << 20);
        for (i, (reference, secret)) in t
            .manifest
            .segments
            .iter()
            .zip(&t.secret.segments)
            .enumerate()
        {
            if stop() {
                return Err("the work was stopped".into());
            }
            let key = drive_archive::layout::object_key(&t.vault, &reference.object_id);
            let limit = drive_archive::crypto::MAX_SEGMENT_CIPHERTEXT + 1024;
            let bytes = source
                .get(&key, limit)
                .map_err(|e| e.message)?
                .ok_or_else(|| format!("segment {i} is not readable"))?;
            let plain = Archive::open_segment(&bytes, reference, secret, &t.version_key)
                .map_err(|e| e.message)?;
            h.update(&plain);
            out.write_all(&plain).map_err(|e| e.to_string())?;
        }
        let whole = h.finish();
        if whole.size != t.secret.size || whole.file_digest != t.secret.file_digest {
            return Err("the version does not match its whole-file digest".into());
        }
        Ok(())
    }

    /// A derivative of the current version of a file, shown only after the
    /// client's own check; `pending` when none passes it. The picture is in
    /// the answer and never on disk.
    pub fn preview_data(&self, path: &str, role: &str) -> Result<Value, String> {
        let (id, vault, v) = {
            let s = self.last()?;
            let id = s.resolve(path).map_err(|e| e.message)?;
            let v = s.catalog.nodes[&id]
                .current_version()
                .cloned()
                .ok_or("the file has no current version")?;
            (id, s.state.vault(), v)
        };
        // The request runs without the session, so that pictures never
        // hold up browsing.
        let records = self
            .device_remote()?
            .sidecars(vault, v.version_id, Some(role))
            .map_err(|e| e.message)?;
        let s = self.last()?;
        Ok(match s.best_sidecar(&records, &v, role) {
            Some((o, mut c)) => {
                let mut sheet = Value::Null;
                if role == SCRUB {
                    let made = ScrubSheet::decode(&c.payload).map_err(|e| e.message)?;
                    if made.pictures == 0 {
                        let why = "this video does not tell its length";
                        return Ok(
                            json!({ "state": "none", "reason": why, "id": id.hex(), "role": role }),
                        );
                    }
                    sheet = json!({ "stepMs": made.step_ms, "columns": made.columns,
                                    "pictures": made.pictures, "durationMs": made.duration_ms });
                    c.payload = made.image;
                }
                json!({
                "state": "ready", "sheet": sheet, "id": id.hex(), "version": v.version_id.hex(), "role": role,
                "width": c.width, "height": c.height, "contentType": c.content_type,
                "signer": o.sidecar.signer_device.hex(),
                "data": drive_protocol::b64::encode(&c.payload),
                })
            }
            None => {
                let name = s.catalog.nodes.get(&id).map(|n| n.name.as_slice());
                let recipe = recipe_for(name.unwrap_or_default(), "");
                let mut why = match recipe {
                    None => json!("this kind of file has no preview"),
                    Some(_) => self.note(&Self::without_picture(&v)),
                };
                let missing = why.is_null() && recipe.is_some_and(|r| !can_make(r, b""));
                if missing {
                    why = json!(pdf::NO_TOOL);
                }
                let state = if why.is_null() { "pending" } else { "none" };
                json!({ "state": state, "reason": why, "id": id.hex(), "role": role,
                        "missing": missing.then_some("poppler-utils"),
                        "offered": records.len() })
            }
        })
    }

    /// Writes a derivative to a file that the caller names.
    pub fn preview(&self, path: &str, role: &str, out: &Path) -> Result<Value, String> {
        let mut r = self.preview_data(path, role)?;
        if let Some(data) = r["data"].take().as_str() {
            let bytes = drive_protocol::b64::decode(data)?;
            r["bytes"] = json!(bytes.len());
            if out.exists() {
                return Err(format!(
                    "{} exists; nothing is written over a file",
                    out.display()
                ));
            }
            private_file(out)
                .and_then(|mut f| f.write_all(&bytes).map_err(|e| e.to_string()))
                .map_err(|e| format!("{}: {e}", out.display()))?;
        }
        r.as_object_mut().expect("an answer").remove("data");
        Ok(r)
    }
}
