//! A video as raw pictures and sound, for a window that plays it itself.
//! The decoder runs in the sandbox without a network. A bridge beside it
//! passes its requests through a socket in its folder, and from there they
//! go only to the loopback address that [`crate::player`] serves.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use serde_json::Value;

/// What a request of the decoder names in the place of the address.
pub const SOURCE: &str = "SOURCE";

/// The sound: two channels of 16 bits.
pub const RATE: u32 = 48_000;

/// A minute of sound may wait. More than that waits only while no picture
/// does, or the decoder could not go on.
const MOST_SOUND: usize = 60 * 2 * RATE as usize;

/// The sound follows the pictures when it is this far off, in seconds.
const OFF: f64 = 0.08;

/// What a video is, as it shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Facts {
    /// Zero when the file does not tell.
    pub seconds: f64,
    /// The measures of the decoded pictures.
    pub width: u32,
    pub height: u32,
    pub rate: f64,
    pub sound: bool,
    /// False for a file that is only sound.
    pub pictures: bool,
    hdr: bool,
}

pub struct Picture {
    pub at: f64,
    /// Four bytes for each pixel: blue, green, red and one without a meaning.
    pub bgra: Vec<u8>,
}

/// Where the video is. It stands still until it is started.
#[derive(Default)]
pub struct Clock(Mutex<(f64, Option<Instant>)>);

impl Clock {
    pub fn now(&self) -> f64 {
        let (at, since) = *self.0.lock().expect("clock");
        at + since.map_or(0., |s| s.elapsed().as_secs_f64())
    }

    pub fn runs(&self) -> bool {
        self.0.lock().expect("clock").1.is_some()
    }

    pub fn start(&self) {
        let mut c = self.0.lock().expect("clock");
        c.1.get_or_insert_with(Instant::now);
    }

    pub fn stop(&self) {
        let mut c = self.0.lock().expect("clock");
        if let Some(s) = c.1.take() {
            c.0 += s.elapsed().as_secs_f64();
        }
    }

    /// Goes to a place and stands there.
    pub fn set(&self, at: f64) {
        *self.0.lock().expect("clock") = (at, None);
    }
}

/// The decoded sound that was not played yet.
#[derive(Default)]
pub struct Sound {
    waiting: Mutex<VecDeque<i16>>,
    taken: Condvar,
    /// The place of the first sample that waits, in samples of one channel
    /// from the beginning of this sound.
    at: Mutex<u64>,
    /// Nothing more comes.
    over: AtomicBool,
}

impl Sound {
    /// What waits, in seconds, whether more may come, and whether any of it
    /// was taken.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn state(&self) -> (f64, bool, bool) {
        let over = self.over.load(Ordering::SeqCst);
        let waiting = self.waiting.lock().expect("sound").len() / 2;
        let taken = *self.at.lock().expect("sound") > 0;
        (waiting as f64 / f64::from(RATE), !over, taken)
    }

    /// Fills `out` with what sounds at `now`, seconds from the beginning of
    /// this sound, or with silence while the video stands. What came too late
    /// is left out, and what is early waits.
    pub fn fill(&self, out: &mut [i16], now: Option<f64>) {
        out.fill(0);
        let Some(now) = now else { return };
        let mut waiting = self.waiting.lock().expect("sound");
        let mut at = self.at.lock().expect("sound");
        let ahead = now - *at as f64 / f64::from(RATE);
        if ahead > OFF {
            let late = ((ahead * f64::from(RATE)) as usize).min(waiting.len() / 2);
            waiting.drain(..late * 2);
            *at += late as u64;
        } else if ahead < -OFF {
            return;
        }
        let n = (out.len() / 2).min(waiting.len() / 2);
        for (o, s) in out.iter_mut().zip(waiting.drain(..n * 2)) {
            *o = s;
        }
        *at += n as u64;
        self.taken.notify_all();
    }

    /// Keeps what was decoded. False when the video was stopped.
    fn add(&self, bytes: &[u8], gate: &Gate) -> bool {
        let mut waiting = self.waiting.lock().expect("sound");
        while waiting.len() > MOST_SOUND && !gate.starved() {
            if gate.stop.load(Ordering::Relaxed) {
                return false;
            }
            let wait = std::time::Duration::from_millis(50);
            waiting = self.taken.wait_timeout(waiting, wait).expect("sound").0;
        }
        waiting.extend(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b)),
        );
        !gate.stop.load(Ordering::Relaxed)
    }
}

/// What the threads of one run share.
#[derive(Default)]
struct Gate {
    stop: AtomicBool,
    /// Pictures that were decoded and not taken yet.
    held: std::sync::atomic::AtomicUsize,
    /// No more pictures come.
    over: AtomicBool,
    /// There are no pictures, so nothing waits for one.
    alone: bool,
}

impl Gate {
    fn starved(&self) -> bool {
        !self.alone && self.held.load(Ordering::Relaxed) == 0 && !self.over.load(Ordering::Relaxed)
    }
}

/// How the pictures of a file show in a room of so many pixels.
fn facts(described: &Value, room: (u32, u32)) -> Result<Facts, String> {
    let streams = described["streams"].as_array();
    let sound = (streams.into_iter().flatten()).any(|s| s["codec_type"] == "audio");
    let seconds = crate::proxy::duration_ms(described) as f64 / 1000.;
    let Some(v) = crate::proxy::video(described) else {
        return match sound {
            true => Ok(Facts::of_sound(seconds)),
            false => Err("the file has no pictures that move and no sound".into()),
        };
    };
    let edge = |k: &str| v[k].as_u64().unwrap_or(0);
    crate::media::within(edge("width"), edge("height"))?;
    let part = |s: &Value, by: char| -> Option<f64> {
        let (a, b) = s.as_str()?.split_once(by)?;
        let n = a.parse::<f64>().ok()? / b.parse::<f64>().ok()?;
        (n.is_finite() && n > 0.).then_some(n)
    };
    let pixel = part(&v["sample_aspect_ratio"], ':')
        .unwrap_or(1.)
        .clamp(0.1, 10.);
    let (mut w, mut h) = (edge("width") as f64 * pixel, edge("height") as f64);
    let turn = v["side_data_list"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|s| s["rotation"].as_f64())
        .unwrap_or(0.);
    if (turn.abs() % 180.).round() == 90. {
        (w, h) = (h, w);
    }
    let fit = (f64::from(room.0) / w).min(f64::from(room.1) / h).min(1.);
    let even = |n: f64| ((n * fit / 2.).round() as u32 * 2).max(2);
    Ok(Facts {
        seconds,
        width: even(w),
        height: even(h),
        rate: part(&v["avg_frame_rate"], '/')
            .or(part(&v["r_frame_rate"], '/'))
            .unwrap_or(25.)
            .clamp(1., 60.),
        sound,
        pictures: true,
        hdr: matches!(
            v["color_transfer"].as_str(),
            Some("smpte2084" | "arib-std-b67")
        ),
    })
}

impl Facts {
    fn of_sound(seconds: f64) -> Self {
        Self {
            seconds,
            width: 2,
            height: 2,
            rate: 25.,
            sound: true,
            pictures: false,
            hdr: false,
        }
    }

    /// Those of a file that the server converts, as the daemon tells them.
    pub fn told(v: &Value) -> Result<Self, String> {
        if v["width"] == 0 && v["sound"] == true {
            return Ok(Self::of_sound(v["seconds"].as_f64().unwrap_or(0.)));
        }
        let edge = |k: &str| v[k].as_u64().and_then(|n| u32::try_from(n).ok());
        let (Some(width), Some(height)) = (edge("width"), edge("height")) else {
            return Err("the measures of the video".into());
        };
        crate::media::within(width.into(), height.into())?;
        Ok(Self {
            seconds: v["seconds"].as_f64().unwrap_or(0.),
            width,
            height,
            rate: v["rate"].as_f64().unwrap_or(25.).clamp(1., 60.),
            sound: v["sound"] == true,
            pictures: true,
            hdr: false,
        })
    }
}

/// What FFmpeg does from a place on. `sound` names the socket for it. With
/// `there` the address itself starts at the place.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn args(f: &Facts, at: f64, there: bool, sound: &str) -> Vec<String> {
    let rate = format!("{:.6}", f.rate);
    let mut filter = String::new();
    if f.hdr {
        filter += TONE;
    }
    filter += &format!(
        "scale={}:{}:flags=bilinear,setsar=1,format=bgra",
        f.width, f.height
    );
    let mut a: Vec<&str> = vec!["-loglevel", "error", "-nostdin", "-threads", "8"];
    let source = format!("{SOURCE}/{}", (at * 1000.).round() as u64);
    let seek = format!("{at:.3}");
    if there {
        a.extend(["-seekable", "0", "-i", &source]);
    } else {
        a.extend(["-ss", &seek, "-i", SOURCE]);
    }
    if f.pictures {
        a.extend(["-map", "0:V:0", "-vf", &filter]);
        a.extend(["-fps_mode", "cfr", "-r", &rate, "-f", "rawvideo", "pipe:1"]);
    }
    let rates = RATE.to_string();
    if f.sound {
        a.extend(["-map", "0:a:0", "-af", "aresample=async=1:first_pts=0"]);
        a.extend(["-ac", "2", "-ar", &rates, "-f", "s16le", sound]);
    }
    a.into_iter().map(String::from).collect()
}

/// The measures and rates of a stream for a slow connection. Without a width
/// it is the sound alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Form {
    pub width: u32,
    pub height: u32,
    pub bitrate: u64,
    pub audio: u64,
}

const TONE: &str = "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,\
                    tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,";

/// What FFmpeg does to make fragments from a place on, whose time starts at
/// zero. Each begins with a key picture.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn form_args(f: &Facts, at: f64, to: &Form) -> Vec<String> {
    let text = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    // As many threads as the container may use at once. By itself FFmpeg counts
    // the processors of the whole computer, and is a third slower with that.
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 8));
    let threads = threads.to_string();
    let mut a = text(&["-loglevel", "error", "-nostdin"]);
    a.extend(text(&["-filter_threads", &threads, "-threads", &threads]));
    a.extend(text(&["-ss", &format!("{at:.3}")]));
    a.extend(text(&["-i", SOURCE]));
    let song = to.width == 0;
    a.extend(text(match song {
        true => &["-map", "0:a:0"],
        false => &["-map", "0:V:0", "-map", "0:a:0?"],
    }));
    a.extend(text(&[
        "-sn",
        "-dn",
        "-map_metadata",
        "-1",
        "-map_chapters",
        "-1",
    ]));
    if !song {
        a.extend(picture_args(f, to, &threads));
    }
    a.extend(text(&[
        "-c:a",
        "aac",
        "-b:a",
        &to.audio.to_string(),
        "-ac",
        "2",
    ]));
    a.extend(text(&[
        "-ar",
        "48000",
        "-af",
        "aresample=async=1:first_pts=0",
    ]));
    if song {
        // Every packet of a sound is a key, so the time cuts the fragments.
        // They are small, and each goes out as soon as it is whole.
        a.extend(text(&["-movflags", "empty_moov+default_base_moof"]));
        a.extend(text(&["-frag_duration", "2000000", "-flush_packets", "1"]));
    } else {
        a.extend(text(&[
            "-movflags",
            "empty_moov+default_base_moof+frag_keyframe",
        ]));
        // By itself a fragment has all its pictures before all its sound. A
        // player that reads only as far as it has room for pictures then gets
        // the sound when its time is over.
        a.extend(text(&["-frag_interleave", "8"]));
    }
    a.extend(text(&["-f", "mp4", "pipe:1"]));
    a
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn picture_args(f: &Facts, to: &Form, threads: &str) -> Vec<String> {
    let text = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    let mut a = Vec::new();
    let filter = format!(
        "{}scale={}:{}:flags=bilinear,setsar=1,format=yuv420p",
        if f.hdr { TONE } else { "" },
        to.width,
        to.height
    );
    a.extend(text(&["-vf", &filter, "-fpsmax", "30", "-c:v", "libx264"]));
    a.extend(text(&["-threads", threads]));
    a.extend(text(&[
        "-preset",
        "veryfast",
        "-profile:v",
        "high",
        "-level",
        "4.0",
    ]));
    let (rate, buffer) = (to.bitrate.to_string(), (2 * to.bitrate).to_string());
    a.extend(text(&[
        "-crf", "24", "-maxrate", &rate, "-bufsize", &buffer,
    ]));
    a.extend(text(&[
        "-force_key_frames",
        &crate::proxy::key_frames(),
        "-bf",
        "0",
    ]));
    a
}

pub use system::{bridge, ready, Reel, Take};

/// What a window sees at one moment.
#[derive(Default)]
pub struct Look {
    /// The newest picture whose time has come.
    pub picture: Option<Picture>,
    /// A later picture is there already.
    pub more: bool,
    /// The last picture was given, or the last of the sound was taken.
    pub ended: bool,
    /// It ended without anything to see or hear.
    pub nothing: bool,
}

#[cfg(target_os = "linux")]
#[path = "reel/linux.rs"]
mod system;

/// The sandboxes of the other systems have no bridge, so another program
/// plays there.
#[cfg(not(target_os = "linux"))]
mod system {
    use super::*;

    pub fn ready(_: &Path) -> bool {
        false
    }

    pub fn bridge(_: &str, _: &[String]) -> Result<i32, String> {
        Err("this system has no bridge".into())
    }

    pub struct Reel(Facts);

    impl Reel {
        pub fn lent(_: &Path, _: &Path, _: &str, facts: Facts) -> Result<Self, String> {
            Ok(Self(facts))
        }
        pub fn open(_: &Path, _: &Path, _: &str, room: (u32, u32)) -> Result<Self, String> {
            facts(&Value::Null, room).map(Self)
        }
        pub fn facts(&self) -> Facts {
            self.0
        }
        pub fn start(&self, _: f64) -> Result<Take, String> {
            Err("another program plays on this system".into())
        }
    }

    pub struct Take(Arc<Sound>);

    impl Take {
        pub fn look(&mut self, _: f64) -> Look {
            Look::default()
        }
        pub fn sound(&self) -> Arc<Sound> {
            self.0.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(more: Value) -> Facts {
        let mut v =
            json!({"codec_type": "video", "width": 1920, "height": 1080, "avg_frame_rate": "30/1"});
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        facts(
            &json!({"streams": [v], "format": {"duration": "61.5"}}),
            (1280, 720),
        )
        .unwrap()
    }

    #[test]
    fn a_video_fits_its_room_as_it_shows() {
        let f = of(json!({}));
        assert_eq!(
            (f.width, f.height, f.rate, f.seconds, f.sound),
            (1280, 720, 30., 61.5, false)
        );
        // A phone writes a turned picture and says so.
        let f = of(json!({"side_data_list": [{"rotation": -90}]}));
        assert_eq!((f.width, f.height), (406, 720));
        // Pixels that are not square, and nothing is enlarged.
        let f = of(json!({"width": 720, "height": 576, "sample_aspect_ratio": "16:11"}));
        assert_eq!((f.width, f.height), (1048, 576));
        assert_eq!(of(json!({"avg_frame_rate": "0/0"})).rate, 25.);
        assert!(facts(&json!({"streams": []}), (1280, 720)).is_err());
        // A song with a cover is no video.
        let cover = json!({"codec_type": "video", "width": 600, "height": 600, "disposition": {"attached_pic": 1}});
        let song =
            json!({"streams": [cover, {"codec_type": "audio"}], "format": {"duration": "61.5"}});
        let f = facts(&song, (1280, 720)).unwrap();
        assert_eq!((f.pictures, f.sound, f.seconds), (false, true, 61.5));
        let huge =
            json!({"streams": [{"codec_type": "video", "width": 1_000_000, "height": 1_000_000}]});
        assert!(facts(&huge, (1280, 720)).is_err());
    }

    #[test]
    fn the_sound_follows_the_pictures() {
        let (s, gate) = (Sound::default(), Gate::default());
        let count = |from: i16, n: i16| -> Vec<u8> {
            (from..from + n)
                .flat_map(|i| [i, i])
                .flat_map(i16::to_le_bytes)
                .collect()
        };
        assert!(s.add(&count(1, 9600), &gate));
        let mut out = [9; 8];
        // It is silent while the video stands, and nothing gets lost.
        s.fill(&mut out, None);
        assert_eq!(out, [0; 8]);
        s.fill(&mut out, Some(0.));
        assert_eq!(out, [1, 1, 2, 2, 3, 3, 4, 4]);
        // The pictures are 0.1 s on: that much is left out.
        s.fill(&mut out, Some(0.1));
        assert_eq!(out[0], 4801);
        // The sound is early: it waits.
        s.fill(&mut out, Some(0.));
        assert_eq!(out, [0; 8]);
        s.fill(&mut out, Some(0.1));
        assert_eq!(out[0], 4805);
        // Nothing is left: silence and no wait.
        s.fill(&mut out, Some(10.));
        assert_eq!(out, [0; 8]);
        gate.stop.store(true, Ordering::Relaxed);
        assert!(!s.add(&count(1, 1), &gate));
    }

    #[test]
    fn a_clock_stands_and_goes() {
        let c = Clock::default();
        c.set(5.);
        assert_eq!((c.now(), c.runs()), (5., false));
        c.start();
        std::thread::sleep(std::time::Duration::from_millis(20));
        c.stop();
        let at = c.now();
        assert!(at > 5.01 && !c.runs());
        assert_eq!(c.now(), at);
    }
}
