//! The vault, its folders and the other surfaces.

use super::*;

impl Drive {
    pub(super) fn sidebar(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let live = self.jobs.iter().filter(|j| !matches!(text(j, "state"), "complete" | "canceled" | "failed")).count();
        let stuck = self.jobs.iter().filter(|j| matches!(text(j, "state"), "blocked" | "failed")).count();
        let count = if stuck > 0 { if stuck == 1 { "1 needs you".into() } else { format!("{stuck} need you") } } else if live > 0 { format!("{live} active") } else { String::new() };
        let item = |id: &'static str, name: &'static str, label: &'static str, view: View, note: String, cx: &mut Context<Self>| {
            let on = self.view == view;
            let spoken = if note.is_empty() { label.to_string() } else { format!("{label}, {note}") };
            nav(t, id, spoken, on)
                .on_click(cx.listener(move |this, _, _, cx| this.go(view, cx)))
                .child(icon(name, t.text))
                .child(div().flex_1().child(label))
                .child(div().text_color(t.text_2).text_size(px(12.)).child(note))
        };
        let waits = match self.pairings.len() {
            0 if self.one_owner() => "one owner".into(),
            0 => String::new(),
            1 => "1 waits".into(),
            n => format!("{n} wait"),
        };
        let root = text(&self.vault, "root").to_string();
        let title = self.title();
        div()
            .id("sidebar")
            .role(Role::Navigation)
            .aria_label("Vault")
            .w(px(240.))
            .flex_none()
            .h_full()
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(1.))
            .bg(t.sunken)
            .border_r_1()
            .border_color(t.border)
            .child(self.takes(nav(t, "root", title.clone(), self.view == View::Files && self.list.folder == text(&self.vault, "root")), &root.clone(), t, cx).font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(move |this, _, w, cx| this.open_folder(&root, w, cx)))
                .child(icon("vault", t.text)).child(div().truncate().child(title)))
            .when_some(self.kit_words(), |d, words| {
                d.child(nav(t, "kit", words.into(), false).text_color(t.pending)
                    .on_click(cx.listener(|this, _, _, cx| this.go(View::Settings, cx)))
                    .child(icon("warn", t.pending)).child(words))
            })
            .child(self.tree(t, cx))
            .child(div().h(px(12.)).flex_none())
            .child(item("nav-recent", "recent", "Recent", View::Recent, String::new(), cx))
            .child(item("nav-transfers", "transfers", "Transfers", View::Transfers, count, cx))
            .child(item("nav-trash", "trash", "Trash", View::Trash, String::new(), cx))
            .child(div().flex_1().min_h(px(12.)))
            .child(item("nav-storage", "storage", "Storage and copies", View::Storage, String::new(), cx))
            .child(item("nav-devices", "devices", "Devices", View::Devices, waits, cx))
            .child(item("nav-settings", "settings", "Settings", View::Settings, String::new(), cx))
            .child(nav(t, "nav-lock", "Lock".into(), false)
                .on_click(cx.listener(|this, _, w, cx| this.lock(w, cx)))
                .child(icon("lock", t.text)).child("Lock"))
            .into_any_element()
    }

    /// What is still to do for the recovery kit.
    fn kit_words(&self) -> Option<&'static str> {
        if !self.owner() {
            return None;
        }
        match text(&self.recovery, "step") {
            "test" => return Some("New kit not opened"),
            "cover" => return Some("New kit not finished"),
            _ => {}
        }
        match text(&self.vault, "recovery") {
            "recovery-ready" => None,
            "kit-exported" => Some("Recovery kit not tested"),
            _ => Some("No recovery kit"),
        }
    }

    /// The folders of the vault under its name, unfolded where the owner
    /// asked for it.
    pub(super) fn tree(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let root = text(&self.vault, "root");
        let n = if root.is_empty() { 0 } else { self.folders.below(root, |id| self.unfolded.contains(id)).len() };
        // Only the rows in view are built.
        let list = uniform_list("tree", n, cx.processor(move |this, range: Range<usize>, _, cx| {
            let rows = this.folders.below(text(&this.vault, "root"), |id| this.unfolded.contains(id));
            range.filter_map(|i| rows.get(i).map(|(f, depth, kids)| this.branch(t, i, f, *depth, *kids, cx))).collect::<Vec<_>>()
        }));
        div().min_h(px(0.)).flex_shrink(1.).child(list.with_sizing_behavior(gpui::ListSizingBehavior::Infer).h_full()).into_any_element()
    }

    fn branch(&self, t: Theme, i: usize, f: &Value, depth: usize, kids: bool, cx: &mut Context<Self>) -> El {
        let (id, name) = (text(f, "id").to_string(), text(f, "name").to_string());
        let (to, unfolded) = (id.clone(), self.unfolded.contains(&id));
        let on = self.view == View::Files && self.list.folder == id;
        let base = self.takes(nav(t, ("folder", i), name.clone(), on), &id, t, cx);
        let base = if kids && !unfolded { self.unfolds(base, id.clone(), cx) } else { base };
        base
            .w_full()
            .gap(px(4.))
            .pl(px(8. + 14. * depth as f32))
            .on_click(cx.listener(move |this, _, w, cx| this.open_folder(&to, w, cx)))
            .child(div().id(("fold", i)).size(px(14.)).flex_none().flex().items_center().justify_center().when(kids, |d| {
                map::spot(d, ("fold", i), format!("Folders in {name}")).role(Role::Button).aria_label(format!("Folders in {name}")).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if !this.unfolded.remove(&id) {
                        this.unfolded.insert(id.clone());
                    }
                    cx.notify();
                })).child(gpui::svg().path(if unfolded { "down" } else { "right" }).size(px(10.)).text_color(t.text_2))
            }))
            .child(icon("folder", t.text))
            .child(div().ml(px(4.)).min_w(px(0.)).truncate().child(name))
            .into_any_element()
    }
}

