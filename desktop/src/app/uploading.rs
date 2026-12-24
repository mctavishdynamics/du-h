//! What other devices are uploading into the open folder: a strip above the
//! files. Nothing in it is saved yet, and each entry says so.

use gpui::img;
use serde_json::{json, Value};

use super::*;

/// One upload of another device.
pub struct Upload {
    pub said: Value,
    pub image: Option<Arc<gpui::Image>>,
}

impl Drive {
    /// Asks for them while a folder is on screen.
    pub(super) fn load_uploading(&mut self, cx: &mut Context<Self>) {
        let id = self.list.folder.clone();
        self.look(Reading::Uploading, json!({"op": "uploading", "id": id}), cx, move |this, r, cx| {
            let mut list = r.ok().and_then(|v| v["uploading"].as_array().cloned()).unwrap_or_default();
            // The uploads of this computer have their own lines.
            list.retain(|u| u["here"] != true);
            let same = this.uploading.0 == id && this.uploading.1.iter().map(|u| &u.said).eq(list.iter());
            let changes = !same && !(list.is_empty() && this.uploading.1.is_empty());
            if same {
                return false;
            }
            // One that ended may be saved: the history says so now.
            let on = |u: &Upload| list.iter().any(|v| v["upload"] == u.said["upload"]);
            if this.uploading.0 == id && !this.uploading.1.iter().all(on) {
                this.look(Reading::Refresh, json!({"op": "refresh"}), cx, |_, _, _| false);
            }
            let shown = list.into_iter().map(|said| Upload { image: files::picture(said.clone()), said }).collect();
            this.uploading = (id, shown);
            changes
        });
    }

    pub(super) fn uploading_strip(&self, t: Theme) -> Option<El> {
        let (folder, list) = &self.uploading;
        if list.is_empty() || *folder != self.list.folder || self.view != View::Files || self.list.found.is_some() {
            return None;
        }
        Some(div().id("uploading").flex().flex_none().gap(em(12.)).p(em(8.)).overflow_x_scroll().border_b_1().border_color(t.border)
            .children(list.iter().enumerate().map(|(i, u)| {
                let name = text(&u.said, "name").to_string();
                let from = u.said["from"].as_str().map(|f| format!(" from {f}")).unwrap_or_default();
                let words = format!("Provisional preview, not saved yet. {}{from}", ui::size(u.said["size"].as_u64().unwrap_or(0)));
                map::spot(div().id(("uploading", i)), format!("uploading-{i}"), format!("{name}. {words}"))
                    .flex().flex_none().gap(em(8.)).items_center().w(em(300.))
                    .children(u.image.clone().map(|p| img(p).w(em(64.)).h(em(48.)).flex_none().object_fit(gpui::ObjectFit::Contain)))
                    .child(div().flex_1().min_w(em(0.)).flex().flex_col()
                        .child(div().truncate().child(name))
                        .child(div().text_size(em(12.)).text_color(t.text_2).child(words)))
            }))
            .into_any_element())
    }
}
