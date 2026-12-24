//! The scrub sheet of a video: small pictures of it at even steps, side by
//! side in one JPEG, so that a person finds a place without playing.

use std::path::Path;

use drive_archive::model::SidecarContent;
use drive_client::media::{ScrubSheet, SCRUB_COLUMNS, SCRUB_PICTURES, SCRUB_PIXELS};

use crate::media::{dimensions, ffmpeg, inspect, left, Limits};
use crate::proxy::duration_ms;

const OUT: &str = "scrub.jpg";
/// The largest sheet that a decoder may leave.
const MOST: u64 = 8 << 20;
/// A video longer than this is read by its key frames alone, which is many
/// times faster and close enough at such steps.
const KEY_FRAMES_FROM_MS: u64 = 120_000;

/// Makes the sheet of the video `work/in`.
pub fn sheet(work: &Path, stop: &dyn Fn() -> bool) -> Result<SidecarContent, String> {
    let described = inspect(work, "in", stop)?;
    dimensions(&described)?;
    let duration = duration_ms(&described);
    let content = |width, height, sheet: ScrubSheet| SidecarContent {
        content_type: "image/jpeg".into(),
        width,
        height,
        payload: sheet.encode(),
    };
    if duration == 0 {
        // Without a length there are no places in it.
        return Ok(content(0, 0, ScrubSheet::default()));
    }
    let step = duration.div_ceil(SCRUB_PICTURES).max(1000);
    let pictures = duration.div_ceil(step);
    let columns = pictures.min(SCRUB_COLUMNS);
    let rows = pictures.div_ceil(columns);
    let mut args: Vec<String> = ["-loglevel", "error", "-nostdin", "-y", "-threads", "2"]
        .map(String::from)
        .to_vec();
    if duration > KEY_FRAMES_FROM_MS {
        args.extend(["-skip_frame", "nokey"].map(String::from));
    }
    args.extend(
        [
            "-i",
            "/work/in",
            "-map",
            "0:V:0",
            "-map_metadata",
            "-1",
            "-vf",
            // Picture n is what shows at n steps; a video that ends before
            // its container says so repeats its last picture.
            &format!(
                "fps=1000/{step}:round=up,\
                 scale='min(iw,{SCRUB_PIXELS})':'min(ih,{SCRUB_PIXELS})':\
                 force_original_aspect_ratio=decrease:force_divisible_by=2,\
                 tpad=stop={SCRUB_PICTURES}:stop_mode=clone,\
                 tile={columns}x{rows}:nb_frames={pictures}"
            ),
            "-frames:v",
            "1",
            "-c:v",
            "mjpeg",
            "-q:v",
            "5",
            "-f",
            "image2",
            &format!("/work/{OUT}"),
        ]
        .map(String::from),
    );
    let seconds = (120 + duration / 4000).min(4 * 3600);
    let limits = Limits {
        memory: 4 << 30,
        seconds,
        cpu: seconds * 2,
        file: MOST,
        background: true,
    };
    ffmpeg(work, &args, limits, stop)?;
    let image = left(&work.join(OUT), MOST)?;
    let (w, h) = dimensions(&inspect(work, OUT, stop)?)?;
    if image.is_empty() || w % columns != 0 || h % rows != 0 {
        return Err("the decoder left something else than a scrub sheet".into());
    }
    let sheet = ScrubSheet {
        duration_ms: duration,
        step_ms: step,
        columns,
        pictures,
        image,
    };
    Ok(content(w / columns, h / rows, sheet))
}
