//! Where to move something: the folders of the vault in columns, as the view
//! has them, in a dialog.

use super::*;

/// The height of the columns.
const HIGH: f32 = 300.;
pub(super) const WIDE: f32 = 736.;

impl Drive {
    /// Asks where to, with the folders as they are now.
    pub(super) fn show_move(&mut self, cx: &mut Context<Self>) {
        let aim = self.aim();
        if aim.is_empty() {
            return;
        }
        let from = self.list.parent_of(&aim);
        let items = aim.iter().map(|e| (text(e, "id").into(), text(e, "name").into())).collect();
        self.show_folders(items, from, None, cx);
    }

    /// Asks for another folder for an upload whose folder is gone.
    pub(super) fn show_place(&mut self, job: i64, name: String, cx: &mut Context<Self>) {
        self.show_folders(Vec::new(), None, Some((job, name)), cx);
    }

    fn show_folders(&mut self, items: Vec<(String, String)>, from: Option<String>, job: Option<(i64, String)>, cx: &mut Context<Self>) {
        self.ask(Self::view_change("folders", json!({})), cx, move |this, r, cx| {
            let tree = match r {
                Ok(v) => Folders::new(v["folders"].as_array().cloned().unwrap_or_default()),
                Err(e) => return this.fail(&e, cx),
            };
            let mut way = vec![text(&this.vault, "root").to_string()];
            // It opens at the folder that holds them.
            way.extend(from.iter().flat_map(|f| tree.path(f)).map(|x| x.1));
            this.fields.filter.update(cx, |f, cx| f.set("", None, cx));
            this.dialogs.show(Modal::Move { items, from, tree, way, shown: None, job });
            this.chooser_scroll = ScrollHandle::new();
            this.chooser_scroll.scroll_to_item(99);
        });
    }

    /// The folders whose name holds what the filter says, in one column.
    pub(super) fn filter_folders(&mut self, cx: &mut Context<Self>) {
        let want = self.fields.filter.read(cx).text().trim().to_lowercase();
        let Some(o) = self.dialogs.open_mut() else { return };
        let Modal::Move { items, tree, way, shown, .. } = &mut o.modal else { return };
        let was = shown.as_ref().and_then(|s| s.get(o.on).cloned()).or(way.last().cloned());
        *shown = (!want.is_empty()).then(|| {
            // A folder cannot go into itself or into what it holds.
            let own = |id: &str| tree.path(id).iter().any(|x| items.iter().any(|i| i.0 == x.1));
            tree.below(&way[0], |_| true).into_iter().filter(|(f, _, _)| text(f, "name").to_lowercase().contains(&want)).map(|(f, _, _)| text(f, "id").to_string()).filter(|id| !own(id)).collect()
        });
        // The chosen folder stays chosen while it shows.
        o.on = shown.as_ref().and_then(|s| s.iter().position(|i| Some(i) == was.as_ref())).unwrap_or(0);
        cx.notify();
    }

    /// The folder that is chosen in the open dialog, and whether the items
    /// can go there.
    pub(super) fn chosen_folder(&self) -> Option<(String, bool)> {
        let o = self.dialogs.open()?;
        let Modal::Move { from, way, shown, .. } = &o.modal else { return None };
        let id = match shown { Some(s) => s.get(o.on)?.clone(), None => way.last()?.clone() };
        let may = from.as_ref() != Some(&id);
        Some((id, may))
    }

    pub(super) fn move_chosen(&mut self, cx: &mut Context<Self>) {
        let Some((to, true)) = self.chosen_folder() else { return };
        let Some(o) = self.dialogs.open() else { return };
        let Modal::Move { items, from, tree, job, .. } = &o.modal else { return };
        if let Some((job, _)) = job {
            let path: Vec<String> = tree.path(&to).into_iter().map(|x| x.0).collect();
            let request = json!({"op": "redirect", "job": job, "to": format!("/{}", path.join("/"))});
            return self.change_in(request, "The upload goes on there.", cx);
        }
        let (items, from, number) = (items.clone(), from.clone(), o.number);
        if self.links.choosing.is_some() {
            self.dialogs.close(number);
            self.back_to_link(Some(to));
            return cx.notify();
        }
        self.dialogs.close(number);
        self.move_to(items, from, to, cx);
    }

    /// The arrow keys go through the columns; a letter goes to the filter.
    pub(super) fn chooser_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let typed = e.keystroke.key_char.clone().filter(|c| !e.keystroke.modifiers.control && !e.keystroke.modifiers.alt && c.trim() == c && !c.is_empty() && c.chars().all(|c| !c.is_control()));
        let alone = self.dialog_focus.is_focused(window);
        if !matches!(self.dialogs.open().map(|o| &o.modal), Some(Modal::Move { .. })) {
            return false;
        }
        if let Some(typed) = typed.filter(|_| alone) {
            let to = self.fields.filter.update(cx, |f, cx| {
                f.set(&typed, Some(typed.len()..typed.len()), cx);
                f.focus_handle_of()
            });
            window.focus(&to, cx);
            self.filter_folders(cx);
            return true;
        }
        let Some(dialogs::Open { modal: Modal::Move { items, tree, way, shown: None, .. }, .. }) = self.dialogs.open_mut() else { return false };
        let kids = |id: &str| -> Vec<String> { tree.kids_of(id).into_iter().map(|f| text(f, "id").to_string()).filter(|id| !items.iter().any(|i| i.0 == *id)).collect() };
        let key = e.keystroke.key.as_str();
        match key {
            "left" if alone && way.len() > 1 => _ = way.pop(),
            "right" if alone => way.extend(kids(&way[way.len() - 1]).into_iter().next()),
            "up" | "down" | "home" | "end" if way.len() > 1 => {
                let all = kids(&way[way.len() - 2]);
                let at = all.iter().position(|i| Some(i) == way.last()).unwrap_or(0);
                let to = match key { "up" => at.saturating_sub(1), "down" => at + 1, "home" => 0, _ => all.len() }.min(all.len().saturating_sub(1));
                if let Some(id) = all.get(to) {
                    way.pop();
                    way.push(id.clone());
                }
                self.chooser_rows.scroll_to_item(to);
            }
            "up" | "down" | "home" | "end" => way.extend(kids(&way[0]).into_iter().next()),
            _ => return false,
        }
        self.chooser_scroll.scroll_to_item(99);
        true
    }

    fn choose_in(&mut self, depth: usize, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialogs::Open { modal: Modal::Move { way, .. }, .. }) = self.dialogs.open_mut() {
            way.truncate(depth + 1);
            if way.last() != Some(&id) {
                way.push(id);
            }
        }
        self.chooser_scroll.scroll_to_item(99);
        window.focus(&self.dialog_focus.clone(), cx);
        cx.notify();
    }

    /// The path and the columns of the dialog.
    pub(super) fn chooser(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let o = self.dialogs.open()?;
        let Modal::Move { items, from, tree, way, shown, .. } = &o.modal else { return None };
        let name = |id: &String| tree.path(id).last().map_or_else(|| self.title(), |x| x.0.clone());
        let last = way.len() - 1;
        let mut path = div().flex_1().min_w(em(0.)).flex().items_center().overflow_hidden();
        for (i, id) in way.iter().enumerate() {
            let to = id.clone();
            if i > 0 {
                path = path.child(gpui::svg().path("next").size(em(14.)).flex_none().text_color(t.mark.opacity(0.75)));
            }
            path = path.child(ui::frame(t, ("way", i), name(id).into(), Kind::Quiet, true, cx.listener(move |this, _, w, cx| this.choose_in(i, to.clone(), w, cx)))
                .h(em(24.)).px(em(4.)).min_w(em(30.)).flex_shrink(if i == last { 1. } else { 8. }).when(i == last, |d| d.font_weight(FontWeight::SEMIBOLD)).child(div().min_w(em(0.)).truncate().child(name(id))));
        }
        let here = |id: &str| from.as_deref() == Some(id);
        let note = || div().flex_none().text_size(em(12.)).font_weight(FontWeight::NORMAL).text_color(t.soft).child("Here now");
        let body: El = if let Some(shown) = shown {
            div().id("found-folders").size_full().overflow_y_scroll().track_scroll(&self.dialog_scroll).flex().flex_col()
                .when(shown.is_empty(), |d| d.child(div().px(em(12.)).py(em(8.)).text_color(t.soft).child("No folder has this name.")))
                .children(shown.iter().enumerate().map(|(i, id)| {
                    let mut place: Vec<String> = tree.path(id).into_iter().map(|x| x.0).collect();
                    let called = place.pop().unwrap_or_default();
                    place.insert(0, self.title());
                    option(t, ("to", i), if here(id) { format!("{called}, they are here now") } else { called.clone() }, o.on == i, false).cursor_pointer()
                        .on_click(cx.listener(move |this, c: &gpui::ClickEvent, _, cx| {
                            if let Some(o) = this.dialogs.open_mut() { o.on = i }
                            if c.click_count() == 2 { this.move_chosen(cx) }
                            cx.notify();
                        }))
                        .child(icon("folder", if o.on == i { t.text } else { t.mark })).child(div().flex_none().max_w(em(420.)).truncate().child(called))
                        .child(div().flex_1().min_w(em(0.)).truncate().text_size(em(12.)).font_weight(FontWeight::NORMAL).text_color(t.soft).child(place.join(" / ")))
                        .when(here(id), |d| d.child(note()))
                })).into_any_element()
        } else {
            div().id("folder-columns").size_full().flex().overflow_x_scroll().track_scroll(&self.chooser_scroll).children(way.iter().enumerate().map(|(depth, id)| {
                let next = way.get(depth + 1);
                let mut kids = tree.kids_of(id);
                kids.sort_by_cached_key(|f| list::natural(text(f, "name")));
                div().h_full().flex().flex_col().map(|d| if depth == last { d.flex_1().min_w(em(236.)) } else { d.w(em(237.)).flex_none().border_r_1().border_color(t.seam) })
                    .child(head(t).child(div().truncate().child(name(id))))
                    .child(div().id(("chooser-rows", depth)).flex_1().min_h(em(0.)).overflow_y_scroll().when(depth + 1 == last, |d| d.track_scroll(&self.chooser_rows)).children(kids.into_iter().enumerate().map(|(i, f)| {
                        let (to, called) = (text(f, "id").to_string(), text(f, "name").to_string());
                        let own = items.iter().any(|i| i.0 == to);
                        let on = next == Some(&to);
                        let lit = if !on { Lit::Off } else if depth + 1 == last { Lit::On } else { Lit::Way };
                        let spot: SharedString = format!("to-{depth}-{i}").into();
                        let white = on;
                        map::spot(div().id(spot.clone()), spot, called.clone()).role(Role::ListBoxOption).aria_label(if here(&to) { format!("{called}, they are here now") } else { called.clone() }).aria_selected(on)
                            .map(|d| line_of(t, d, lit, false, i % 2 == 1))
                            .map(|d| if own { d.opacity(0.45) } else {
                                let into = to.clone();
                                d.cursor_pointer().on_click(cx.listener(move |this, _, w, cx| this.choose_in(depth, into.clone(), w, cx)))
                            })
                            .child(icon("folder", if white { t.text } else { t.mark })).child(div().flex_1().min_w(em(0.)).truncate().child(called))
                            .when(here(&to), |d| d.child(note()))
                            .child(gpui::svg().path("next").size(em(14.)).flex_none().text_color(if white { t.text } else { t.mark }))
                    })))
            })).into_any_element()
        };
        Some(div().flex().flex_col().min_h(em(0.))
            .child(div().h(em(36.)).flex_none().px(em(8.)).flex().items_center().gap(em(8.)).child(path)
                .child(div().w(em(168.)).flex_none().h(em(28.)).px(em(8.)).flex().items_center().gap(em(8.)).rounded(em(4.)).border_1().border_color(t.edge).bg(t.well).shadow(vec![theme::sunk()]).child(icon("search", t.mark)).child(div().flex_1().min_w(em(0.)).child(self.fields.filter.clone()))))
            .child(div().h(em(HIGH)).flex_shrink(1.).min_h(em(120.)).border_t_1().border_b_1().border_color(t.seam).overflow_hidden().child(body))
            .into_any_element())
    }
}
