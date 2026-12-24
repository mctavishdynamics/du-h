//! How the file list is arranged and changed: sorting, the grid, the menu
//! of actions, and changes that show before they are saved.

use super::*;
use gpui::{MouseButton, Pixels, Point, Window};

pub(super) const TILE: (f32, f32) = (176., 184.);

#[derive(Clone, Copy, PartialEq)]
pub(super) enum By {
    Name,
    Size,
    Time,
}

/// A change that shows at once, while the daemon saves it.
pub(super) enum Change {
    Add { folder: String, id: String, name: String },
    Rename { id: String, name: String },
    /// Gone from the list, except from the folder that they went to.
    Hide { ids: Vec<String>, to: Option<String> },
}

pub(super) struct Edit {
    number: usize,
    change: Change,
    /// Saved or refused: the next reading of the list replaces it.
    done: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Act {
    Open,
    Reveal,
    Download,
    Versions,
    Rename,
    Move,
    Trash,
    UploadFiles,
    UploadFolder,
}

pub(super) struct Menu {
    at: Point<Pixels>,
    items: Vec<(Act, &'static str)>,
    on: usize,
}

/// Names in the order that people expect: without case, numbers by value.
fn natural(name: &str) -> Vec<(u8, u64, String)> {
    let mut out: Vec<(u8, u64, String)> = Vec::new();
    for c in name.to_lowercase().chars() {
        match (c.to_digit(10), out.last_mut()) {
            (Some(d), Some((0, n, _))) => *n = n.saturating_mul(10).saturating_add(d as u64),
            (Some(d), _) => out.push((0, d as u64, String::new())),
            (None, Some((1, _, t))) => t.push(c),
            (None, _) => out.push((1, 0, c.to_string())),
        }
    }
    out
}

impl Drive {
    /// The rows that show: the folder or the matches, with the changes that
    /// are being saved, in the chosen order.
    pub(super) fn arrange(&mut self) {
        let at = self.entries.get(self.cursor).map(|e| text(e, "id").to_string());
        let source = self.found.as_ref().unwrap_or(&self.listing);
        let mut rows = source["entries"].as_array().cloned().unwrap_or_default();
        let here = self.found.is_none().then(|| text(&self.listing, "id"));
        for e in &self.edits {
            match &e.change {
                Change::Add { folder, id, name } => {
                    if here == Some(folder) && !rows.iter().any(|r| text(r, "name") == name) {
                        rows.push(json!({"id": id, "name": name, "kind": "folder", "saving": true}));
                    }
                }
                Change::Rename { id, name } => {
                    for r in rows.iter_mut().filter(|r| text(r, "id") == id) {
                        r["name"] = json!(name);
                        r["saving"] = json!(true);
                    }
                }
                Change::Hide { ids, to } => {
                    if to.is_none() || (here.is_some() && here != to.as_deref()) {
                        rows.retain(|r| !ids.iter().any(|i| i == text(r, "id")));
                    }
                }
            }
        }
        if self.found.is_none() {
            let (by, down) = self.sort;
            let fact = |e: &Value| {
                let f = self.facts.get(&key(e));
                f.and_then(|f| f[if by == By::Size { "size" } else { "mtimeMs" }].as_i64()).unwrap_or(-1)
            };
            rows.sort_by_cached_key(|e| natural(text(e, "name")));
            if by != By::Name {
                rows.sort_by_cached_key(fact);
            }
            if down {
                rows.reverse();
            }
            rows.sort_by_key(|e| !is_folder(e));
        }
        self.entries = rows;
        let last = self.entries.len().saturating_sub(1);
        self.cursor = at
            .and_then(|id| self.entries.iter().position(|e| text(e, "id") == id))
            .unwrap_or(self.cursor)
            .min(last);
        self.anchor = self.anchor.min(last);
    }

    /// Sorting by size or time needs those of every file.
    pub(super) fn want_all(&mut self, cx: &mut Context<Self>) {
        if self.sort.0 != By::Name && self.found.is_none() {
            self.want_facts(self.entries.clone(), cx);
        }
    }

    pub(super) fn sort_by(&mut self, by: By, cx: &mut Context<Self>) {
        let (was, down) = self.sort;
        self.sort = (by, if was == by { !down } else { by != By::Name });
        self.arrange();
        self.want_all(cx);
        cx.notify();
    }

    pub(super) fn switch_grid(&mut self, cx: &mut Context<Self>) {
        self.grid = !self.grid;
        self.refocus = true;
        // Only a preference: the next start may forget it.
        let _ = std::fs::write(self.paths.state.join("window.json"), json!({"grid": self.grid}).to_string());
        cx.notify();
    }

    /// Shows a change now and saves it behind the list.
    pub(super) fn edit(&mut self, change: Change, request: Value, done: String, undo: Option<Value>, cx: &mut Context<Self>) {
        self.edit_count += 1;
        let number = self.edit_count;
        self.edits.push(Edit { number, change, done: false });
        self.refocus |= self.modal.take().is_some();
        self.selected.clear();
        self.arrange();
        self.ask(request, cx, move |this, r, cx| {
            for e in this.edits.iter_mut().filter(|e| e.number == number) {
                e.done = true;
            }
            match r {
                Ok(_) if done.is_empty() => {}
                Ok(_) => this.say_undo(done, undo, cx),
                Err(e) => this.say(ui::sentence(&e), cx),
            }
            this.load(cx);
        });
        cx.notify();
    }

    /// The saved changes that a reading of the list from now on contains.
    pub(super) fn saved_edits(&self) -> Vec<usize> {
        self.edits.iter().filter(|e| e.done).map(|e| e.number).collect()
    }

    pub(super) fn drop_edits(&mut self, saved: &[usize]) {
        self.edits.retain(|e| !saved.contains(&e.number));
    }

    /// Checks a new name with what this computer knows, and then saves it.
    pub(super) fn confirm_name(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let name = self.fields.name.read(cx).text();
        let (id, was) = match &self.modal {
            Some(Modal::NewFolder) => (String::new(), String::new()),
            Some(Modal::Rename { id, name }) => (id.clone(), name.clone()),
            _ => return,
        };
        if name.is_empty() || self.busy {
            return;
        }
        if name == was {
            self.modal = None;
            self.refocus = true;
            return cx.notify();
        }
        let row = self.rows().iter().find(|e| text(e, "id") == id);
        let folder = row.and_then(|e| e["parent"].as_str()).unwrap_or(&self.folder).to_string();
        self.busy = true;
        self.view_of("preflight", json!({"id": folder, "names": [name]}), cx, move |this, r, cx| {
            this.busy = false;
            let n = match r {
                Ok(v) => v["names"][0].clone(),
                Err(e) => return this.error = ui::sentence(&e),
            };
            let there = &n["existing"];
            if n["state"] == "invalid" {
                this.error = format!("{}.", ui::sentence(text(&n, "reason")));
            } else if !there.is_null() && text(there, "id") != id {
                this.error = format!("{} is in this folder already. Choose another name.", text(there, "name"));
            } else if id.is_empty() {
                let id = drive_daemon::Id::random().hex();
                let request = Self::view_change("newFolder", json!({"id": folder, "name": name, "newId": id}));
                this.edit(Change::Add { folder, id, name }, request, String::new(), None, cx);
            } else {
                let request = Self::view_change("renameItem", json!({"id": id, "name": name}));
                this.edit(Change::Rename { id, name }, request, String::new(), None, cx);
            }
        });
        cx.notify();
    }

    pub(super) fn trash_picked(&mut self, cx: &mut Context<Self>) {
        let list = self.picked();
        let ids: Vec<String> = list.iter().map(|e| text(e, "id").to_string()).collect();
        let done = match &list[..] {
            [] => return,
            [e] => format!("{} is in the trash.", text(e, "name")),
            _ => format!("{} items are in the trash.", list.len()),
        };
        let undo = Self::view_change("untrashItem", json!({"ids": ids}));
        let request = Self::view_change("trashItem", json!({"ids": ids}));
        self.edit(Change::Hide { ids, to: None }, request, done, Some(undo), cx);
    }

    pub(super) fn move_to(&mut self, ids: Vec<String>, to: String, cx: &mut Context<Self>) {
        let request = Self::view_change("moveItem", json!({"ids": ids, "folder": to}));
        let done = format!("Moved {}.", ui::plural(ids.len(), "item"));
        self.edit(Change::Hide { ids, to: Some(to) }, request, done, None, cx);
    }

    // -- the menu of actions ----------------------------------------------------------

    fn open_menu(&mut self, at: Point<Pixels>, items: Vec<(Act, &'static str)>, window: &mut Window, cx: &mut Context<Self>) {
        if items.is_empty() {
            return;
        }
        self.menu = Some(Menu { at, items, on: 0 });
        window.focus(&self.menu_focus.clone(), cx);
        cx.notify();
    }

    /// Everything that can be done with the selection.
    pub(super) fn open_actions(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self.picked();
        let mut items = Vec::new();
        if let [e] = &picked[..] {
            items.push((Act::Open, if is_folder(e) { "Open" } else { "Preview" }));
            if self.found.is_some() {
                items.push((Act::Reveal, "Show in folder"));
            }
        }
        if !picked.is_empty() && self.online {
            items.push((Act::Download, "Download"));
        }
        if matches!(&picked[..], [e] if !is_folder(e)) {
            items.push((Act::Versions, "Version history"));
        }
        if !picked.is_empty() && self.can_write() {
            if picked.len() == 1 {
                items.push((Act::Rename, "Rename"));
            }
            items.extend([(Act::Move, "Move to a folder"), (Act::Trash, "Move to trash")]);
        }
        self.open_menu(at, items, window, cx);
    }

    pub(super) fn open_upload(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu(at, vec![(Act::UploadFiles, "Files"), (Act::UploadFolder, "A folder")], window, cx);
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        window.focus(&self.list.clone(), cx);
        cx.notify();
    }

    fn act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
        let one = self.picked().first().cloned();
        match act {
            Act::UploadFiles => self.upload_dialog(false, cx),
            Act::UploadFolder => self.upload_dialog(true, cx),
            Act::Download => self.download(cx),
            Act::Move => self.show_move(cx),
            Act::Trash => self.trash_picked(cx),
            Act::Open | Act::Reveal | Act::Versions | Act::Rename => {
                let Some(e) = one else { return };
                match act {
                    Act::Open => self.open(&e, window, cx),
                    Act::Reveal => self.open_folder(text(&e, "parent"), window, cx),
                    Act::Versions => self.show_versions(&e, cx),
                    _ => self.ask_name(Modal::Rename { id: text(&e, "id").into(), name: text(&e, "name").into() }, window, cx),
                }
            }
        }
    }

    pub(super) fn menu_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = &mut self.menu else { return };
        let n = m.items.len();
        match e.keystroke.key.as_str() {
            "down" => m.on = (m.on + 1) % n,
            "up" => m.on = (m.on + n - 1) % n,
            "home" => m.on = 0,
            "end" => m.on = n - 1,
            "enter" | "space" => {
                let act = m.items[m.on].0;
                self.act(act, window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// True when a menu was open.
    pub(super) fn dismiss_menu(&mut self) -> bool {
        self.menu.take().is_some()
    }

    pub(super) fn menu_view(&self, t: Theme, window: &Window, cx: &mut Context<Self>) -> Option<El> {
        let m = self.menu.as_ref()?;
        let room = window.viewport_size();
        let (w, h) = (px(190.), px(m.items.len() as f32 * 28. + 10.));
        let x = m.at.x.min(room.width - w - px(6.)).max(px(6.));
        let y = m.at.y.min(room.height - h - px(6.)).max(px(6.));
        let close = |button| (button, cx.listener(|this: &mut Self, _: &gpui::MouseDownEvent, w: &mut Window, cx| this.close_menu(w, cx)));
        let ((left, on_left), (right, on_right)) = (close(MouseButton::Left), close(MouseButton::Right));
        Some(
            div().id("menu-room").occlude().absolute().inset_0().on_mouse_down(left, on_left).on_mouse_down(right, on_right)
                .child(
                    div().id("menu").role(Role::Menu).aria_label("Actions").track_focus(&self.menu_focus).on_key_down(cx.listener(Self::menu_key))
                        .occlude().absolute().left(x).top(y).w(w).p(px(4.)).flex().flex_col().rounded(px(8.)).border_1().border_color(t.border).bg(t.surface).shadow_lg()
                        .children(m.items.iter().enumerate().map(|(i, (act, label))| {
                            let act = *act;
                            div().id(("menu", i)).role(Role::MenuItem).aria_label(*label).aria_selected(m.on == i)
                                .h(px(28.)).px(px(8.)).flex().items_center().rounded(px(4.)).cursor_pointer()
                                .when(m.on == i, |d| d.bg(t.selected()))
                                .hover(move |s| s.bg(t.hover()))
                                .when(act == Act::Trash, |d| d.text_color(t.failure))
                                .on_click(cx.listener(move |this, _, w, cx| this.act(act, w, cx)))
                                .child(*label)
                        })),
                )
                .into_any_element(),
        )
    }

    // -- rows and tiles -------------------------------------------------------------------

    /// Whether the preview lies over the list instead of beside it.
    pub(super) fn narrow(&self, window: &Window) -> bool {
        f32::from(window.viewport_size().width) < NARROW
    }

    /// How many items stand beside each other.
    pub(super) fn across(&self, window: &Window) -> usize {
        if !self.grid {
            return 1;
        }
        let side = if self.panel && !self.narrow(window) { PANEL } else { 0. };
        let room = f32::from(window.viewport_size().width) - 240. - side - 16.;
        ((room / TILE.0) as usize).max(1)
    }

    /// What a row and a tile share: the role, the selection and the mouse.
    pub(super) fn item(&self, t: Theme, i: usize, focused: bool, spoken: String, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let e = &self.rows()[i];
        let on = self.selected.contains(text(e, "id"));
        let entry = e.clone();
        div()
            .id(("row", i))
            .role(Role::ListBoxOption)
            .aria_label(spoken)
            .aria_selected(on)
            .aria_position_in_set(i + 1)
            .aria_size_of_set(self.rows().len())
            .border_2()
            .border_color(if focused && self.cursor == i { t.accent } else { gpui::transparent_black() })
            .when(on, |d| d.bg(t.selected()))
            .when(!on, |d| d.hover(move |s| s.bg(t.hover())))
            .when(e["saving"] == true, |d| d.opacity(0.65))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, m: &gpui::MouseDownEvent, w, cx| {
                if this.rows().get(i).is_some_and(|e| !this.selected.contains(text(e, "id"))) {
                    this.select(i, false, false);
                }
                this.cursor = i;
                // The list would take the focus back from the menu.
                w.prevent_default();
                cx.stop_propagation();
                this.open_actions(m.position, w, cx);
            }))
            .on_click(cx.listener(move |this, c: &gpui::ClickEvent, w, cx| {
                let m = c.modifiers();
                this.select(i, m.shift, m.control);
                w.focus(&this.list.clone(), cx);
                if c.click_count() == 2 {
                    this.open(&entry, w, cx);
                }
                cx.notify();
            }))
    }

    pub(super) fn tile(&self, t: Theme, i: usize, focused: bool, cx: &mut Context<Self>) -> El {
        let e = &self.rows()[i];
        let folder = is_folder(e);
        let flags = if folder { Vec::new() } else { self.evidence(e) };
        let picture = self.pictures.get(&format!("{}/thumbnail", key(e))).cloned().flatten();
        let spoken = self.spoken(e, &flags);
        self.item(t, i, focused, spoken, cx)
            .w(px(TILE.0 - 8.)).h(px(TILE.1 - 8.)).p(px(7.)).rounded(px(6.)).flex().flex_col().gap(px(6.))
            .child(div().h(px(124.)).flex_none().rounded(px(4.)).bg(t.sunken).flex().items_center().justify_center().overflow_hidden().child(match picture {
                Some(p) => img(p).size_full().object_fit(gpui::ObjectFit::Contain).into_any_element(),
                None => gpui::svg().path(if folder { "folder" } else { "file" }).size(px(34.)).text_color(t.text_2).into_any_element(),
            }))
            .child(div().flex().items_center().gap(px(8.))
                .child(div().flex_1().min_w(px(0.)).truncate().child(text(e, "name").to_string()))
                .when_some(self.moving_words(e), |d, (words, stuck)| d.child(div().id("moving").max_w(px(80.)).truncate().text_size(px(12.)).text_color(if stuck { t.pending } else { t.text_2 }).child(words)))
                .when(!folder, |d| d.child(ui::strip(t, &flags, false))))
            .into_any_element()
    }

    /// A heading that sorts by its column.
    pub(super) fn sorter(&self, t: Theme, id: &'static str, label: &'static str, by: By, cx: &mut Context<Self>) -> El {
        let (now, down) = self.sort;
        let arrow = if now != by || self.found.is_some() { "" } else if down { " ↓" } else { " ↑" };
        div().id(id).role(Role::Button).aria_label(format!("Sort by {label}")).cursor_pointer().text_color(t.text_2).text_size(px(12.))
            .hover(move |s| s.text_color(t.text))
            .on_click(cx.listener(move |this, _, _, cx| this.sort_by(by, cx)))
            .child(format!("{label}{arrow}"))
            .into_any_element()
    }

    // -- another server -------------------------------------------------------------------

    /// The vaults set aside, each with a way back.
    pub(super) fn kept(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let list = self.status["kept"].as_array().cloned().unwrap_or_default();
        list.into_iter().enumerate().map(|(i, v)| {
            let (first, second) = kept_words(&v);
            line(t).child(two(t, first, second))
                .child(button(t, ("kept", i), "Go back to it", Kind::Plain, !self.busy, cx.listener(move |this, _, _, cx| {
                    if this.phase == Phase::NoVault {
                        this.switch(text(&v, "id").into(), cx);
                    } else {
                        this.error.clear();
                        this.modal = Some(Modal::Leave { to: Some(v.clone()) });
                        cx.notify();
                    }
                })))
                .into_any_element()
        }).collect()
    }

    /// Sets the present vault aside and opens another, or none.
    pub(super) fn switch(&mut self, to: Value, cx: &mut Context<Self>) {
        self.busy = true;
        self.ask(json!({"op": "switch-vault", "to": to}), cx, |this, r, _| {
            this.busy = false;
            match r {
                Ok(_) => {
                    this.forget();
                    this.setup = Setup::Choose;
                    this.error.clear();
                    this.moving = Some(std::time::Instant::now());
                    this.phase = Phase::Asking;
                }
                Err(e) => this.error = ui::sentence(&e),
            }
        });
        cx.notify();
    }
}

/// What tells a vault set aside from another: its own name is sealed.
pub(super) fn kept_words(v: &Value) -> (String, String) {
    let server = text(v, "service").trim_start_matches("https://").to_string();
    let id = text(v, "vault").get(..8).unwrap_or("").to_string();
    (server, format!("Vault {id}, set aside {}", ui::when(v["at"].as_i64().unwrap_or(0))))
}
