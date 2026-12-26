//! Places in a video: small pictures of it at even steps on one sheet. A row
//! of them is the time of the video below its picture.

use gpui::{img, Image, ObjectFit};
use serde_json::Value;

use super::*;

pub const ROLE: &str = "scrub";

/// A place in a video: 1:05, or 1:02:03.
pub fn clock(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// The sheet of small pictures of one video.
#[derive(Clone)]
pub(super) struct Film {
    picture: Arc<Image>,
    pub width: f32,
    height: f32,
    step: f64,
    columns: u64,
    pictures: u64,
    long: f64,
}

impl Film {
    fn new(sheet: &Value, picture: Arc<Image>) -> Option<Self> {
        let n = |k: &str| sheet[k].as_u64().filter(|n| *n > 0);
        let (step, pictures) = (n("stepMs")? as f64 / 1000., n("pictures")?);
        Some(Self { picture, width: n("width")? as f32, height: n("height")? as f32, step, columns: n("columns")?, pictures, long: n("durationMs").map_or(step * pictures as f64, |d| d as f64 / 1000.) })
    }

    pub fn seconds(&self) -> f64 {
        self.long
    }

    /// How many pictures of this height fill a line.
    pub fn cells(&self, wide: f32, high: f32) -> usize {
        ((wide / (high * self.width / self.height)).round() as usize).clamp(1, 200)
    }

    /// Where on the sheet the picture of a place is: its column and its row.
    fn nth(&self, seconds: f64) -> (u64, u64) {
        let n = ((seconds / self.step) as u64).min(self.pictures - 1);
        (n % self.columns, n / self.columns)
    }

    fn sheet(&self) -> gpui::Img {
        img(self.picture.clone()).absolute().object_fit(ObjectFit::Fill)
    }

    /// The picture of a place at its own size.
    pub fn at(&self, seconds: f64) -> El {
        let ((x, y), (w, h)) = (self.nth(seconds), (self.width, self.height));
        div().relative().w(px(w)).h(px(h)).flex_none().overflow_hidden()
            .child(self.sheet().left(px(-w * x as f32)).top(px(-h * y as f32)).w(px(w * self.columns as f32)).h(px(h * self.pictures.div_ceil(self.columns) as f32)))
            .into_any_element()
    }

    /// The middle of the picture of a place, in a cell of the row.
    pub fn frame(&self, seconds: f64, wide: f32, high: f32) -> El {
        let ((x, y), w) = (self.nth(seconds), high * self.width / self.height);
        // A cell that is wider than the picture must not show its neighbour.
        let (seen, left) = (w.min(wide), (w - wide).max(0.) / 2.);
        div().absolute().top_0().left(em((wide - seen) / 2.)).w(em(seen)).h(em(high)).overflow_hidden()
            .child(self.sheet().left(em(-w * x as f32 - left)).top(em(-high * y as f32)).w(em(w * self.columns as f32)).h(em(high * self.pictures.div_ceil(self.columns) as f32)))
            .into_any_element()
    }
}

impl Drive {
    /// The small pictures of a video, when they are here.
    pub(super) fn film(&self, e: &Value) -> Option<Film> {
        Film::new(self.sheets.get(&pictures::name(&key(e), ROLE))?, self.picture_of(e, ROLE)?)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_place_reads_like_a_clock() {
        assert_eq!([0, 65, 3723].map(super::clock), ["0:00", "1:05", "1:02:03"]);
    }

    #[test]
    fn a_row_shows_the_pictures_of_its_places() {
        let sheet = serde_json::json!({"stepMs": 20_000, "columns": 2, "pictures": 4, "durationMs": 75_000, "width": 160, "height": 90});
        let picture = std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![]));
        let film = super::Film::new(&sheet, picture.clone()).unwrap();
        assert_eq!((film.seconds(), film.cells(853., 48.)), (75., 10));
        assert_eq!([0., 21., 59., 75., 900.].map(|s| film.nth(s)), [(0, 0), (1, 0), (0, 1), (1, 1), (1, 1)]);
        assert!(super::Film::new(&serde_json::json!({"stepMs": 0}), picture).is_none());
    }
}
