//! The streaming copy of a video: whether a source needs one, and the
//! decoder run that makes it. The copy is an MP4 with its index first, so
//! any player can seek in it through verified byte ranges.

use std::path::Path;

use serde_json::Value;

use crate::hardware::{self, Encoder};
use crate::media::{ffmpeg, Limits};

/// The measures of a copy, from MediaDefaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quality {
    /// The shorter edge has at most this many pixels.
    pub edge: u64,
    pub bitrate: u64,
    pub audio: u64,
}

pub const STANDARD: Quality = Quality {
    edge: 720,
    bitrate: 2_000_000,
    audio: 128_000,
};

/// For a slow connection.
pub const LOW: Quality = Quality {
    edge: 360,
    bitrate: 500_000,
    audio: 64_000,
};

const KEYFRAME_SECONDS: u64 = 2;

impl Quality {
    /// A source that needs more than this gets a copy even when every client
    /// can decode it.
    fn high(self) -> u64 {
        2 * self.bitrate
    }
}

pub fn key_frames() -> String {
    format!("expr:gte(t,n_forced*{KEYFRAME_SECONDS})")
}

pub const OUT: &str = "proxy.mp4";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// The original plays well as it is.
    Original,
    /// Only the container, and perhaps the sound, does not suit players.
    Remux,
    Transcode,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub how: How,
    /// Zero when the file does not tell.
    pub duration_ms: u64,
    pub quality: Quality,
    /// The size of the source, as it is shown.
    size: (u64, u64),
    copy_audio: bool,
    /// The picture has a high dynamic range, which 8 bits cannot hold.
    hdr: bool,
}

/// The first real video stream; a cover picture is none.
pub fn video(described: &Value) -> Option<&Value> {
    described["streams"]
        .as_array()?
        .iter()
        .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1)
}

fn seconds(described: &Value) -> f64 {
    described["format"]["duration"]
        .as_str()
        .and_then(|d| d.parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d > 0.)
        .unwrap_or(0.)
}

/// The length of a file, zero when it does not tell.
pub fn duration_ms(described: &Value) -> u64 {
    (seconds(described) * 1000.) as u64
}

pub fn plan(described: &Value, name: &str, size: u64, quality: Quality) -> Plan {
    let seconds = seconds(described);
    let v = video(described).unwrap_or(&Value::Null);
    let codec = v["codec_name"].as_str().unwrap_or("");
    let plain = matches!(v["pix_fmt"].as_str(), Some("yuv420p" | "yuvj420p"));
    let audio = described["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["codec_type"] == "audio")
        .map(|s| s["codec_name"].as_str().unwrap_or(""));
    let copy_audio = matches!(audio, None | Some("aac" | "mp3"));
    let low = seconds > 0. && size as f64 * 8. / seconds <= quality.high() as f64;
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let how = if !low || !plain {
        How::Transcode
    } else {
        match (codec, ext.as_str()) {
            ("h264", "mp4" | "m4v") if copy_audio => How::Original,
            ("vp8" | "vp9", "webm") if matches!(audio, None | Some("opus" | "vorbis")) => {
                How::Original
            }
            ("h264", _) => How::Remux,
            _ => How::Transcode,
        }
    };
    Plan {
        how,
        duration_ms: (seconds * 1000.) as u64,
        quality,
        size: (
            v["width"].as_u64().unwrap_or(0),
            v["height"].as_u64().unwrap_or(0),
        ),
        copy_audio,
        hdr: matches!(
            v["color_transfer"].as_str(),
            Some("smpte2084" | "arib-std-b67")
        ),
    }
}

impl Plan {
    /// The length to plan with: six hours when the file does not tell.
    fn seconds(&self) -> u64 {
        match self.duration_ms {
            0 => 6 * 3600,
            ms => ms / 1000 + 1,
        }
    }

    /// An upper bound of the size of the result.
    pub fn most_bytes(&self, source: u64) -> u64 {
        const SLACK: u64 = 64 << 20;
        match self.how {
            How::Original => 0,
            How::Remux => source + source / 4 + SLACK,
            How::Transcode => {
                self.seconds() * (self.quality.bitrate + self.quality.audio) / 8 * 3 / 2 + SLACK
            }
        }
    }
}

/// With `raw`, the pictures go to the standard output for an encoder that
/// runs beside; the sound is made here in both cases.
fn args(plan: &Plan, threads: u64, tone: bool, raw: bool) -> Vec<String> {
    let q = plan.quality;
    let threads = threads.to_string();
    let mut a: Vec<String> = [
        "-loglevel",
        "error",
        "-nostdin",
        "-y",
        "-threads",
        &threads,
        "-i",
        "/work/in",
        "-map",
        "0:V:0",
        "-map",
        "0:a:0?",
        "-sn",
        "-dn",
        "-map_metadata",
        "-1",
        "-map_chapters",
        "-1",
    ]
    .map(String::from)
    .to_vec();
    if plan.how == How::Remux {
        a.extend(["-c:v", "copy"].map(String::from));
    } else {
        // The shorter edge has the ceiling, so a tall video keeps its
        // sharpness; nothing is enlarged and every edge is even.
        let mut filter = format!(
            "scale='if(gte(iw,ih),-2,trunc(min(iw,{})/2)*2)':\
             'if(gte(iw,ih),trunc(min(ih,{})/2)*2,-2)'",
            q.edge, q.edge
        );
        if tone {
            filter += ",zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,\
                       tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv";
        }
        filter += ",format=yuv420p";
        let (rate, buffer) = (q.bitrate.to_string(), (2 * q.bitrate).to_string());
        a.extend(["-vf", &filter, "-fpsmax", "60"].map(String::from));
        let encode = [
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-profile:v",
            "high",
            "-crf",
            "23",
            "-maxrate",
            &rate,
            "-bufsize",
            &buffer,
            "-force_key_frames",
            &key_frames(),
            "-threads",
            &threads,
        ];
        if raw {
            a.extend(["-c:v", "rawvideo"].map(String::from));
        } else {
            a.extend(encode.map(String::from));
        }
    }
    if plan.how == How::Remux && plan.copy_audio {
        a.extend(["-c:a", "copy"].map(String::from));
    } else {
        a.extend(["-c:a", "aac", "-b:a", &q.audio.to_string(), "-ac", "2"].map(String::from));
    }
    if raw {
        a.extend(["-f", "matroska", "pipe:1"].map(String::from));
        return a;
    }
    a.extend(
        [
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
            &format!("/work/{OUT}"),
        ]
        .map(String::from),
    );
    a
}

/// The size that a copy has: that of the source, down to the ceiling, with
/// even edges.
fn target(plan: &Plan) -> Option<(u64, u64)> {
    let (w, h) = plan.size;
    let short = w.min(h).min(plan.quality.edge) / 2 * 2;
    // FFmpeg rounds the long edge to the nearest even number.
    let long =
        |long: u64, whole: u64| (long as f64 * short as f64 / whole as f64 / 2.).round() as u64 * 2;
    match (w, h) {
        (0, _) | (_, 0) => None,
        _ if w >= h => Some((long(w, h), short)),
        _ => Some((short, long(h, w))),
    }
}

/// Writes the copy of `work/in` to `work/proxy.mp4`, on the graphics chip
/// when `chip` names one that works, and else in software. Both follow the
/// same plan.
pub fn run(
    work: &Path,
    plan: &Plan,
    source: u64,
    chip: Option<Encoder>,
    stop: &dyn Fn() -> bool,
) -> Result<(), String> {
    // Half of the processors, so that the computer stays usable.
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get() as u64 / 2)
        .clamp(1, 8)
        .min(crate::worker::cores().unwrap_or(8));
    let seconds = (600 + plan.seconds() * 8).min(24 * 3600);
    let limits = Limits {
        memory: 8 << 30,
        seconds,
        cpu: seconds * (threads + 1),
        file: plan.most_bytes(source),
        background: true,
    };
    if let (Some(chip), How::Transcode, Some(size)) = (chip, plan.how, target(plan)) {
        let decode = args(plan, threads, plan.hdr, true);
        let q = plan.quality;
        match hardware::run(work, chip, decode, q, size, plan.duration_ms, limits, stop) {
            Ok(()) => {
                crate::hooks::done("chip");
                return Ok(());
            }
            Err(_) if stop() => return Err("the work was stopped".into()),
            Err(e) => eprintln!("{} made no copy, the software does it: {e}", chip.name()),
        }
    }
    let made = ffmpeg(work, &args(plan, threads, plan.hdr, false), limits, stop);
    if made.is_err() && plan.hdr && !stop() {
        // Flat colours are better than no copy.
        return ffmpeg(work, &args(plan, threads, false, false), limits, stop);
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn how(name: &str, video: &str, pix: &str, audio: Option<&str>, mbit: u64) -> How {
        let mut streams = vec![
            json!({"codec_type": "video", "codec_name": "mjpeg", "disposition": {"attached_pic": 1}}),
            json!({"codec_type": "video", "codec_name": video, "pix_fmt": pix}),
        ];
        streams.extend(audio.map(|a| json!({"codec_type": "audio", "codec_name": a})));
        let d = json!({"streams": streams, "format": {"duration": "80.0"}});
        plan(&d, name, mbit * 10_000_000, STANDARD).how
    }

    #[test]
    fn only_sources_that_need_it_get_a_copy() {
        let p = "yuv420p";
        assert_eq!(how("a.mp4", "h264", p, Some("aac"), 3), How::Original);
        assert_eq!(how("a.webm", "vp9", p, Some("opus"), 3), How::Original);
        assert_eq!(how("a.MKV", "h264", p, Some("ac3"), 3), How::Remux);
        assert_eq!(how("a.mov", "h264", p, None, 3), How::Remux);
        assert_eq!(how("a.mp4", "h264", p, Some("aac"), 20), How::Transcode);
        assert_eq!(how("a.mp4", "hevc", p, Some("aac"), 3), How::Transcode);
        assert_eq!(how("a.mp4", "h264", "yuv420p10le", None, 3), How::Transcode);
    }

    #[test]
    fn a_file_without_a_length_is_made_again() {
        let d = json!({"streams": [{"codec_type": "video", "codec_name": "h264", "pix_fmt": "yuv420p"}], "format": {}});
        assert_eq!(plan(&d, "a.mp4", 1000, STANDARD).how, How::Transcode);
    }
}
