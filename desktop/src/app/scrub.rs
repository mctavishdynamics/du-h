//! Places in a video: small pictures of it at even steps, on a track below
//! its poster. The one under the pointer shows, and a press plays from there.

use gpui::{img, ObjectFit};
use serde_json::Value;

use super::*;


pub const ROLE: &str = "scrub";

/// A place in a video: 1:05, or 1:02:03.
pub fn clock(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// The seconds from the start at picture `n` of a sheet.
fn seconds(sheet: &Value, n: u64) -> u64 {
    n * sheet["stepMs"].as_u64().unwrap_or(0) / 1000
}

impl Drive {
    /// The measures of the sheet of a video, when it is here.
    fn sheet_of(&self, id: &str) -> Option<&Value> {
        self.sheets.get(id).filter(|s| s["pictures"].as_u64().unwrap_or(0) > 0)
    }

    /// The picture at the place that the pointer is on.
    pub(super) fn moment(&self, e: &Value) -> Option<El> {
        let id = pictures::name(&key(e), ROLE);
        let (of, n) = self.moment.as_ref()?;
        if *of != id {
            return None;
        }
        let (sheet, picture) = (self.sheet_of(&id)?, self.picture_of(e, ROLE)?);
        let n_of = |k: &str| sheet[k].as_u64().unwrap_or(1).max(1);
        let (w, h, columns) = (n_of("width") as f32, n_of("height") as f32, n_of("columns"));
        let rows = n_of("pictures").div_ceil(columns);
        let at = clock(seconds(sheet, *n));
        Some(div().flex().flex_col().items_center().gap(em(4.))
            .child(div().relative().w(px(w)).h(px(h)).flex_none().overflow_hidden().rounded(em(4.))
                .child(img(picture).absolute().left(px(-w * (n % columns) as f32)).top(px(-h * (n / columns) as f32))
                    .w(px(w * columns as f32)).h(px(h * rows as f32)).object_fit(ObjectFit::Fill)))
            .child(map::spot(div().id("moment"), "moment", at.clone()).child(at))
            .into_any_element())
    }

    /// The track below the poster.
    pub(super) fn track(&mut self, t: Theme, e: &Value, cx: &mut Context<Self>) -> Option<El> {
        self.want_picture(e, ROLE, cx);
        let id = pictures::name(&key(e), ROLE);
        let sheet = self.sheet_of(&id)?.clone();
        let count = sheet["pictures"].as_u64().unwrap_or(0);
        let now = self.moment.as_ref().filter(|(of, _)| *of == id).map(|m| m.1);
        let path = self.list.path_of(e);
        let words = format!("Find a place in the video. {}", clock(seconds(&sheet, now.unwrap_or(0))));
        let (of, sheet_keys, path_keys) = (id.clone(), sheet.clone(), path.clone());
        Some(map::spot(div().id("track"), "track", words.clone()).role(Role::Slider).aria_label(words).tab_index(0)
            .h(em(18.)).w_full().flex_none().flex().rounded(em(4.)).overflow_hidden().bg(t.well).border_1().border_color(t.edge)
            .focus_visible(|s| s.border_color(t.text))
            .on_key_down(cx.listener(move |this, k: &gpui::KeyDownEvent, _, cx| {
                let n = this.moment.as_ref().filter(|(m, _)| *m == of).map(|m| m.1);
                match k.keystroke.key.as_str() {
                    "right" => this.moment = Some((of.clone(), n.map_or(0, |n| (n + 1).min(count - 1)))),
                    "left" => this.moment = Some((of.clone(), n.unwrap_or(0).saturating_sub(1))),
                    "enter" => this.play_from(&path_keys, play::Form::Copy, seconds(&sheet_keys, n.unwrap_or(0)) as f64, cx),
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .children((0..count).map(|n| {
                let (of, path, at) = (id.clone(), path.clone(), seconds(&sheet, n));
                map::spot(div().id(("place", n as usize)), ("place", n as usize), "").flex_1().h_full().cursor_pointer()
                    .when(now == Some(n), |d| d.bg(t.text))
                    .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                        if *on {
                            this.moment = Some((of.clone(), n));
                        } else if this.moment.as_ref().is_some_and(|m| *m == (of.clone(), n)) {
                            this.moment = None;
                        }
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.play_from(&path, play::Form::Copy, at as f64, cx)))
            }))
            .into_any_element())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_place_reads_like_a_clock() {
        assert_eq!([0, 65, 3723].map(super::clock), ["0:00", "1:05", "1:02:03"]);
    }
}
