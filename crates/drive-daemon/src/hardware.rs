//! Encoding a streaming copy on a graphics chip. A chip is used only after
//! it encoded a real picture sequence here, and its result only after a check
//! against the plan; everything else is encoded in software, in the same job.
//!
//! The file of a person is hostile input, so the process that decodes it has
//! no access to a graphics driver. It gives raw pictures in one fixed format
//! to a second process, in a sandbox of its own, which holds the chip and
//! never sees the file.

use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;

use crate::media::{dimensions, finish, inspect, start, Limits};
use crate::proxy::{self, Quality};

const FFMPEG: &str = "/usr/bin/ffmpeg";
const RENDER: &str = "/dev/dri/renderD128";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoder {
    Nvenc,
    Vaapi,
    /// For tests: passes the probe and then fails, or makes another size.
    Broken,
    Wrong,
}

impl Encoder {
    pub fn name(self) -> &'static str {
        match self {
            Self::Nvenc => "NVENC",
            Self::Vaapi => "VA-API",
            Self::Broken | Self::Wrong => "test",
        }
    }

    /// The device files that it needs, of which the first must exist.
    fn devices(self) -> &'static [&'static str] {
        match self {
            Self::Nvenc => &[
                "/dev/nvidia0",
                "/dev/nvidiactl",
                "/dev/nvidia-uvm",
                "/dev/nvidia-modeset",
            ],
            Self::Vaapi => &[RENDER],
            Self::Broken | Self::Wrong => &[],
        }
    }

    /// The arguments that encode the pictures of the standard input to
    /// `/work/<out>`, at the measures of `q`.
    fn args(self, q: Quality, out: &str) -> Vec<String> {
        let mut a: Vec<String> = ["-loglevel", "error", "-nostdin", "-y"]
            .map(String::from)
            .to_vec();
        if self == Self::Vaapi {
            a.extend(["-vaapi_device", RENDER].map(String::from));
        }
        a.extend(
            [
                "-f",
                "matroska",
                "-codec:v",
                "rawvideo",
                "-codec:a",
                "aac",
                "-i",
                "pipe:0",
                "-map",
                "0",
                "-map_metadata",
                "-1",
            ]
            .map(String::from),
        );
        let (rate, most) = ((q.bitrate * 3 / 4).to_string(), q.bitrate.to_string());
        let own: &[&str] = match self {
            Self::Nvenc => &[
                "-c:v",
                "h264_nvenc",
                "-preset",
                "p5",
                "-rc",
                "vbr",
                "-cq",
                "23",
                "-b:v",
                "0",
                "-forced-idr",
                "1",
            ],
            Self::Vaapi => &[
                "-vf",
                "format=nv12,hwupload",
                "-c:v",
                "h264_vaapi",
                "-rc_mode",
                "VBR",
                "-b:v",
                &rate,
            ],
            Self::Broken => &["-c:v", "no_such_encoder"],
            Self::Wrong => &["-vf", "scale=64:64", "-c:v", "libx264"],
        };
        a.extend(own.iter().map(|x| x.to_string()));
        a.extend(
            [
                "-profile:v",
                "high",
                "-maxrate",
                &most,
                "-bufsize",
                &(2 * q.bitrate).to_string(),
                "-force_key_frames",
                &proxy::key_frames(),
                "-c:a",
                "copy",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
                &format!("/work/{out}"),
            ]
            .map(String::from),
        );
        a
    }
}

static FOUND: OnceLock<Option<Encoder>> = OnceLock::new();

/// The encoder that a job found working, without looking for one.
pub fn known() -> Option<&'static str> {
    (*FOUND.get()?).map(Encoder::name)
}

/// The encoder that works on this computer, found out once.
pub fn encoder(scratch: &Path, stop: &dyn Fn() -> bool) -> Option<Encoder> {
    match crate::hook!("DRIVE_TEST_ENCODER").as_deref() {
        Some("broken") => return Some(Encoder::Broken),
        Some("wrong") => return Some(Encoder::Wrong),
        _ => {}
    }
    // DRIVE_HARDWARE=off keeps the graphics chip out of it.
    if std::env::var("DRIVE_HARDWARE").is_ok_and(|v| v == "off") {
        return None;
    }
    if let Some(found) = FOUND.get() {
        return *found;
    }
    let found = [Encoder::Nvenc, Encoder::Vaapi]
        .into_iter()
        .find(|e| Path::new(e.devices()[0]).exists() && probe(scratch, *e, stop).unwrap_or(false));
    // A probe that a lock cut short says nothing.
    if !stop() {
        let _ = FOUND.set(found);
    }
    found
}

/// Whether an encoder makes a right video of a test picture.
fn probe(scratch: &Path, e: Encoder, stop: &dyn Fn() -> bool) -> Result<bool, String> {
    let work = crate::media::Work::new(scratch)?;
    let args: Vec<String> = [
        "-loglevel",
        "error",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=1280x720:rate=30",
        "-frames:v",
        "60",
        "-pix_fmt",
        "yuv420p",
        "-c:v",
        "rawvideo",
        "-f",
        "matroska",
        "pipe:1",
    ]
    .map(String::from)
    .to_vec();
    let limits = Limits {
        memory: 4 << 30,
        seconds: 30,
        cpu: 60,
        file: 64 << 20,
        background: true,
    };
    pipe(&work.0, e, args, proxy::STANDARD, "probe.mp4", limits, stop)?;
    let made = inspect(&work.0, "probe.mp4", stop)?;
    Ok(is_right(&made, (1280, 720), 2000))
}

/// Whether the result has the size, the length and the kind of picture that
/// the software would have given it.
fn is_right(made: &serde_json::Value, size: (u64, u64), duration_ms: u64) -> bool {
    let Some(v) = proxy::video(made) else {
        return false;
    };
    let length = proxy::duration_ms(made);
    // The decoder turns the video of a phone upright.
    let is = dimensions(made);
    v["codec_name"] == "h264"
        && v["pix_fmt"] == "yuv420p"
        && (is == Ok(size) || is == Ok((size.1, size.0)))
        // Zero when the source does not tell its length.
        && (duration_ms == 0 || length.abs_diff(duration_ms) <= 1000 + duration_ms / 100)
}

/// Runs the decoder and the encoder side by side, joined by a pipe.
fn pipe(
    work: &Path,
    e: Encoder,
    decode: Vec<String>,
    q: Quality,
    out: &str,
    limits: Limits,
    stop: &dyn Fn() -> bool,
) -> Result<(), String> {
    // The encoder writes to a folder of its own and sees nothing else.
    let own = work.join("chip");
    let _ = fs::remove_dir_all(&own);
    fs::create_dir(&own).map_err(|e| e.to_string())?;
    let mut from = start(work, FFMPEG, &decode, limits, None, Stdio::null())?;
    let raw = from.stdout.take().ok_or("the decoder has no output")?;
    let devices: Vec<&str> = e
        .devices()
        .iter()
        .copied()
        .filter(|d| Path::new(d).exists())
        .collect();
    let to = start(
        &own,
        FFMPEG,
        &e.args(q, out),
        limits,
        Some(&devices),
        Stdio::from(raw),
    );
    let made = to.and_then(|to| finish(to, limits, stop));
    if made.is_err() {
        let _ = from.kill();
    }
    let read = finish(from, limits, stop);
    made?;
    read?;
    let result = own.join(out);
    // The next step reads it like the result of the software, as a file of
    // bounded size that is no link.
    let m = fs::symlink_metadata(&result).map_err(|e| e.to_string())?;
    if !m.is_file() || m.len() > limits.file {
        return Err("the encoder left something else than a video".into());
    }
    fs::rename(&result, work.join(out)).map_err(|e| e.to_string())
}

/// Encodes `work/in` as `decode` says, and checks the result.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    work: &Path,
    e: Encoder,
    decode: Vec<String>,
    q: Quality,
    size: (u64, u64),
    duration_ms: u64,
    limits: Limits,
    stop: &dyn Fn() -> bool,
) -> Result<(), String> {
    let r = pipe(work, e, decode, q, proxy::OUT, limits, stop).and_then(|()| {
        let made = inspect(work, proxy::OUT, stop)?;
        if is_right(&made, size, duration_ms) {
            Ok(())
        } else {
            Err("the graphics chip made something else than the plan".into())
        }
    });
    if r.is_err() {
        let _ = fs::remove_file(work.join(proxy::OUT));
    }
    let _ = fs::remove_dir_all(work.join("chip"));
    r
}
