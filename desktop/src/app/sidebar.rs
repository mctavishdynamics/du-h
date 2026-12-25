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
                .child(div().text_color(t.text_2).text_size(em(12.)).child(note))
        };
        let waits = match self.pairings.len() {
            0 if self.one_owner() => "one full access".into(),
            0 => String::new(),
            1 => "1 waits".into(),
            n => format!("{n} wait"),
        };
        let root = text(&self.vault, "root").to_string();
        let title = self.title();
        let shared = self.shared.is_some();
        let tree = self.tree(t, cx);
        let (tree, below) = if shared { (None, Some(tree)) } else { (Some(tree), None) };
        div()
            .id("sidebar")
            .role(Role::Navigation)
            .aria_label("Vault")
            .w(em(240.))
            .flex_none()
            .h_full()
            .p(em(8.))
            .flex()
            .flex_col()
            .gap(em(1.))
            .bg(t.sunken)
            .border_r_1()
            .border_color(t.border)
            .children(self.own_entry(t, cx))
            .when(!shared, |d| d.child(self.takes(nav(t, "root", title.clone(), self.view == View::Files && self.list.folder == text(&self.vault, "root")), &root.clone(), t, cx).font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(move |this, _, w, cx| this.open_folder(&root, w, cx)))
                .child(icon("vault", t.text)).child(div().truncate().child(title))))
            .when_some(self.kit_words(), |d, words| {
                d.child(nav(t, "kit", words.into(), false).text_color(t.pending)
                    .on_click(cx.listener(|this, _, _, cx| this.go(View::Settings, cx)))
                    .child(icon("warn", t.pending)).child(words))
            })
            .children(tree)
            .child(self.shares_section(t, below, cx))
            .child(div().h(em(12.)).flex_none())
            .child(item("nav-recent", "recent", "Recent", View::Recent, String::new(), cx))
            .child(item("nav-transfers", "transfers", "Transfers", View::Transfers, count, cx))
            .child(item("nav-trash", "trash", "Trash", View::Trash, String::new(), cx))
            .child(div().flex_1().min_h(em(12.)))
            .when_some(storage::filled(&self.coverage).filter(|p| *p >= storage::TIGHT), |d, part| {
                let words = format!("{} % of the space used", (part * 100.).floor());
                d.child(nav(t, "tight", words.clone(), false).text_color(t.pending).on_click(cx.listener(|this, _, _, cx| this.go(View::Storage, cx)))
                    .child(icon("warn", t.pending)).child(words))
            })
            .child(item("nav-storage", "storage", "Storage and copies", View::Storage, String::new(), cx))
            .when(shared, |d| d.child(item("nav-people", "devices", "People", View::People, String::new(), cx)))
            .child(item("nav-devices", "devices", "Devices", View::Devices, waits, cx))
            .child(item("nav-settings", "settings", "Settings", View::Settings, String::new(), cx))
            .child(nav(t, "nav-lock", "Lock".into(), false)
                .on_click(cx.listener(|this, _, w, cx| this.ask_lock(w, cx)))
                .child(icon("lock", t.text)).child("Lock"))
            .into_any_element()
    }

    /// What is still to do for the recovery kit.
    fn kit_words(&self) -> Option<&'static str> {
        if !self.owner() || self.shared.is_some() {
            return None;
        }
        match text(&self.recovery, "step") {
            "test" => return Some("New kit not opened"),
            "cover" => return Some("New kit not finished"),
            "replaced" => return Some("New kit is void"),
            _ => {}
        }
        match text(&self.vault, "recovery") {
            "recovery-ready" => None,
            "kit-exported" => Some("Recovery kit not tested"),
            _ => Some("No recovery kit"),
        }
    }

    /// The folders of the tree that show, in their order, each with its
    /// depth and whether it holds others.
    fn branches(&self) -> Vec<(&Value, usize, bool)> {
        match text(&self.vault, "root") {
            "" => Vec::new(),
            root => self.folders.below(root, |id| self.unfolded.contains(id)),
        }
    }

    /// Where the arrow keys stand in the tree: where they were, or else on
    /// the open folder, or on the first one.
    fn branch_at(&self, rows: &[(&Value, usize, bool)]) -> usize {
        let find = |id: &str| rows.iter().position(|r| text(r.0, "id") == id);
        find(&self.tree_at).or_else(|| find(&self.list.folder)).unwrap_or(0)
    }

    fn fold(&mut self, id: &str, open: bool, cx: &mut Context<Self>) {
        if open {
            self.unfolded.insert(id.into());
        } else {
            self.unfolded.remove(id);
        }
        cx.notify();
    }

    fn tree_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if k.modifiers.modified() {
            return;
        }
        let rows = self.branches();
        let at = self.branch_at(&rows);
        let Some((f, depth, kids)) = rows.get(at).copied() else { return };
        let id = text(f, "id").to_string();
        let open = self.unfolded.contains(&id);
        let to = match k.key.as_str() {
            "up" => at.saturating_sub(1),
            "down" => (at + 1).min(rows.len() - 1),
            "home" => 0,
            "end" => rows.len() - 1,
            // Out of an open folder it folds, else it goes to the one above.
            "left" if kids && open => return self.fold(&id, false, cx),
            "left" => rows[..at].iter().rposition(|r| r.1 < depth).unwrap_or(at),
            "right" if kids && !open => return self.fold(&id, true, cx),
            "right" if kids => at + 1,
            "enter" | "space" => {
                self.tree_at = id.clone();
                self.open_folder(&id, window, cx);
                // The keyboard stays here, so that the next folder is one key away.
                return window.focus(&self.tree_focus.clone(), cx);
            }
            _ => return,
        };
        self.tree_at = text(rows[to].0, "id").into();
        self.tree_scroll.scroll_to_item(to, ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    /// The folders of the vault under its name, unfolded where the owner
    /// asked for it. One tab stop, in which the arrow keys move.
    pub(super) fn tree(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let n = self.branches().len();
        // Only the rows in view are built.
        let list = uniform_list("tree", n, cx.processor(move |this, range: Range<usize>, window, cx| {
            let rows = this.branches();
            let at = this.branch_at(&rows);
            let focused = this.tree_focus.is_focused(window);
            range.filter_map(|i| rows.get(i).map(|(f, depth, kids)| this.branch(t, i, f, *depth, *kids, (i == at, focused), cx))).collect::<Vec<_>>()
        })).track_scroll(&self.tree_scroll);
        if n == 0 {
            return div().into_any_element();
        }
        div().id("folders").role(Role::Tree).aria_label("Folders").track_focus(&self.tree_focus).on_key_down(cx.listener(Self::tree_key))
            .min_h(em(0.)).flex_shrink(1.).child(list.with_sizing_behavior(gpui::ListSizingBehavior::Infer).h_full()).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn branch(&self, t: Theme, i: usize, f: &Value, depth: usize, kids: bool, (at, focused): (bool, bool), cx: &mut Context<Self>) -> El {
        let (id, name) = (text(f, "id").to_string(), text(f, "name").to_string());
        let (to, unfolded) = (id.clone(), self.unfolded.contains(&id));
        let on = self.view == View::Files && self.list.folder == id;
        let base = self.takes(entry(t, ("folder", i), name.clone(), on), &id, t, cx);
        let base = if kids && !unfolded { self.unfolds(base, id.clone(), cx) } else { base };
        base
            .role(Role::TreeItem).aria_selected(on).aria_level(depth + 1)
            .when(kids, |d| d.aria_expanded(unfolded))
            .when(at, |d| d.aria_active_descendant())
            .when(at && focused, |d| ui::ring(d, t.accent))
            .w_full()
            .gap(em(4.))
            .pl(em(8. + 14. * depth as f32))
            .on_click(cx.listener(move |this, _, w, cx| {
                this.tree_at = to.clone();
                this.open_folder(&to, w, cx);
            }))
            .child(div().id(("fold", i)).size(em(14.)).flex_none().flex().items_center().justify_center().when(kids, |d| {
                map::spot(d, ("fold", i), format!("Folders in {name}")).on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.fold(&id, !unfolded, cx);
                })).child(gpui::svg().path(if unfolded { "down" } else { "right" }).size(em(10.)).text_color(t.text_2))
            }))
            .child(icon("folder", t.text))
            .child(div().ml(em(4.)).min_w(em(0.)).truncate().child(name))
            .into_any_element()
    }
}
