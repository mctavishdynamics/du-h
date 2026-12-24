//! The file list, its toolbar and the preview beside it.

use super::*;
use super::browse::Act;

pub(super) const TILE: (f32, f32) = (176., 196.);

/// How long a folder may take before the skeleton shows.
pub(super) const SKELETON: Duration = Duration::from_millis(120);

/// A name that fits into `room`, cut in its middle: its end tells photos of
/// one day apart.
fn shorten(name: &str, room: f32, width: impl Fn(&str) -> f32) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    if width(name) <= room {
        return name.to_string();
    }
    let parts: Vec<&str> = name.graphemes(true).collect();
    let cut = |keep: usize| {
        let end = (keep / 2).max(keep.min(9));
        format!("{}…{}", parts[..keep - end].concat(), parts[parts.len() - end..].concat())
    };
    let (mut fits, mut wide) = (0, parts.len());
    while wide - fits > 1 {
        let half = (fits + wide) / 2;
        if width(&cut(half)) <= room { fits = half } else { wide = half }
    }
    cut(fits)
}

/// The picture in an answer of the daemon.
pub(super) fn picture(v: Value) -> Option<Arc<Image>> {
    use base64::Engine;
    use gpui::ImageFormat;
    let format = match text(&v, "contentType") {
        "image/jpeg" => ImageFormat::Jpeg,
        "image/png" => ImageFormat::Png,
        "image/webp" => ImageFormat::Webp,
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(text(&v, "data")).ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

pub(super) fn by_words(by: By) -> &'static str {
    match by { By::Name => "Name", By::Size => "Size", By::Time => "Modified" }
}

/// How many names match; the list holds only the first of very many.
fn matches(shown: usize, all: Option<u64>) -> String {
    match all {
        Some(all) if all > shown as u64 => format!("The first {shown} of {all} matches"),
        _ if shown == 1 => "1 match".into(),
        _ => format!("{shown} matches"),
    }
}

/// How far a file is that comes into the folder.
fn coming_words(j: &Value) -> String {
    let (size, done) = (j["size"].as_u64().unwrap_or(0), j["confirmedBytes"].as_u64().unwrap_or(0));
    match text(j, "state") {
        "failed" => "Upload failed".into(),
        "blocked" => "Upload needs you".into(),
        "paused" => "Upload paused".into(),
        "waitingForNetwork" => "Waiting for network".into(),
        "complete" => "Uploaded".into(),
        "canceled" => "Upload canceled".into(),
        "transferring" if size > 0 => format!("Uploading, {} %", done * 100 / size),
        _ => "Uploading".into(),
    }
}

/// The same, with the reason when it stopped.
fn stopped_words(j: &Value) -> String {
    let reason = text(j, "reason");
    if transfers::is_stuck(j) && !reason.is_empty() { format!("{}: {reason}", coming_words(j)) } else { coming_words(j) }
}

/// What the mark of a conflict means, and what ends it.
const CONFLICT: &str = "Two devices changed this file at the same time, and both versions are kept. The mark goes when you rename or delete this one.";

/// A file that stands beside another one because two devices changed it.
fn conflicts(e: &Value) -> bool {
    e["conflict"] == true && !is_folder(e)
}

/// The quiet mark of such a file. A screen reader hears it with its row.
fn conflict_mark(t: Theme, i: usize) -> El {
    map::spot(div().id(("conflict", i)), ("conflict", i), "").flex_none().px(em(5.)).rounded(em(4.)).border_1().border_color(t.border).text_color(t.text_2).text_size(em(11.)).line_height(em(14.))
        .tooltip(ui::tip(CONFLICT)).child("conflict").into_any_element()
}

/// Why the daemon has no picture and expects none.
fn why_none(v: &Value) -> String {
    if v["missing"] == "poppler-utils" {
        return "The browser can show this PDF. For a preview of its first page here, install poppler\u{2011}utils on this computer.".into();
    }
    format!("There is no preview: {}. The file itself is not affected.", text(v, "reason").trim_end_matches('.'))
}

impl Drive {
    /// Back and Forward, at the start of every surface.
    pub(super) fn ways(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let way = |id: &'static str, icon_name: &'static str, label: &'static str, back: bool, cx: &mut Context<Self>| {
            ui::frame(t, id, label.into(), Kind::Quiet, self.trail.leads(back), cx.listener(move |this, _, w, cx| this.travel(back, w, cx)))
                .px(em(5.)).child(icon(icon_name, t.text_2))
        };
        div().flex_none().flex()
            .when(self.slim(), |d| d.child(icon_button(t, "menu-way", "menu", "The vault and its pages", cx.listener(|this, _, _, cx| {
                this.drawer = !this.drawer;
                cx.notify();
            }))))
            .child(way("back-way", "left", "Back", true, cx)).child(way("forward-way", "right", "Forward", false, cx)).into_any_element()
    }

    /// Files may be added to the folder that is on screen, and only there.
    pub(super) fn can_add(&self) -> bool {
        self.can_write() && self.list.ready() && self.list.found.is_none()
    }

    /// Sizes, times and pictures of the rows in view.
    fn want(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let n = self.list.rows.len();
        let rows = self.list.rows[range.start.min(n)..range.end.min(n)].to_vec();
        for e in rows.iter().rev().filter(|e| !e["media"].is_null()) {
            self.want_picture(e, "thumbnail", cx);
        }
        self.want_facts(rows, cx);
    }

    /// Sorting by size or time needs those of every file.
    pub(super) fn want_all(&mut self, cx: &mut Context<Self>) {
        if self.list.order().is_some_and(|o| o.0 != By::Name) {
            self.want_facts(self.list.rows.clone(), cx);
        }
    }

    pub(super) fn sort_by(&mut self, by: By, cx: &mut Context<Self>) {
        self.list.sort_by(by);
        self.want_all(cx);
        cx.notify();
    }

    pub(super) fn want_facts(&mut self, mut rows: Vec<Value>, cx: &mut Context<Self>) {
        rows.retain(|e| !is_folder(e) && !is_job(e) && !self.list.asked.contains(&key(e)));
        if rows.is_empty() {
            return;
        }
        for e in &rows {
            self.list.asked.insert(key(e));
        }
        let ids: Vec<&str> = rows.iter().map(|e| text(e, "id")).collect();
        self.ask(Self::view_change("facts", json!({"ids": ids})), cx, {
            let rows = rows.clone();
            move |this, r, _| {
                let Ok(v) = r else {
                    for e in &rows {
                        this.list.asked.remove(&key(e));
                    }
                    return;
                };
                for e in &rows {
                    this.list.facts.insert(key(e), v[text(e, "id")].clone());
                }
                if this.list.order().is_some_and(|o| o.0 != By::Name) {
                    this.list.arrange();
                }
            }
        });
    }

    pub(super) fn want_picture(&mut self, e: &Value, role: &'static str, cx: &mut Context<Self>) {
        let job = pictures::Job { id: pictures::name(&key(e), role), path: self.list.path_of(e), role };
        self.pictures.want(job, Instant::now());
        // After the frame it is known what is in view.
        cx.spawn(async move |this, cx| this.update(cx, |this, cx| this.fetch_pictures(cx)).ok()).detach();
    }

    /// Sends the next requests for pictures, a few at a time.
    pub(super) fn fetch_pictures(&mut self, cx: &mut Context<Self>) {
        while let Some(job) = self.pictures.next() {
            let ticket = self.requests.ticket(None);
            let answer = self.call(json!({"op": "preview-data", "path": job.path, "role": job.role}), |r| match r {
                Ok(v) if v["state"] == "none" => (None, Some(why_none(&v)), Value::Null),
                Ok(v) => {
                    let mut sheet = v["sheet"].clone();
                    if !sheet.is_null() {
                        (sheet["width"], sheet["height"]) = (v["width"].clone(), v["height"].clone());
                    }
                    (picture(v), None, sheet)
                }
                Err(_) => (None, None, Value::Null),
            });
            cx.spawn(async move |this, cx| {
                let (picture, why, sheet) = answer.await.unwrap_or_default();
                this.update(cx, |this, cx| {
                    if this.requests.accept(ticket) {
                        match why {
                            Some(why) => _ = this.unpictured.insert(job.id.clone(), why),
                            None => _ = this.unpictured.remove(&job.id),
                        }
                        if !sheet.is_null() {
                            this.sheets.insert(job.id.clone(), sheet);
                        }
                        this.pictures.answer(&job.id, picture, Instant::now());
                        this.fetch_pictures(cx);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// Why no picture is there.
    fn no_picture(&self, e: &Value, role: &str) -> String {
        if e["media"].is_null() {
            return "This kind of file has no preview.".into();
        }
        match self.unpictured.get(&pictures::name(&key(e), role)) {
            Some(why) => why.clone(),
            None => "Preview pending: waiting for a device that can make it. The file itself is complete.".into(),
        }
    }

    /// Asks for the previews of a file, or of all that a folder holds.
    pub(super) fn make_previews(&mut self, path: String, cx: &mut Context<Self>) {
        self.running.insert("make-previews".into());
        self.ask(json!({"op": "make-previews", "path": path}), cx, |this, r, cx| {
            this.running.remove("make-previews");
            let v = match r {
                Ok(v) => v,
                Err(e) => return this.fail(&e, cx),
            };
            let n = |key: &str| v[key].as_u64().unwrap_or(0) as usize;
            let mut words = match (n("videos") + n("pictures"), n("waiting")) {
                (0, _) => "There is nothing here that has a preview.".to_string(),
                (_, 0) => "Every preview is made.".into(),
                (_, left) => format!("{} being made.", ui::are(left, "preview")),
            };
            if n("failed") > 0 {
                words = format!("{} could not be made.{}", ui::plural(n("failed"), "preview"), if n("waiting") > 0 { format!(" {words}") } else { String::new() });
            }
            if n("needPoppler") > 0 {
                let left = format!("{} left out: install poppler\u{2011}utils for previews of PDF files here.", ui::plural(n("needPoppler"), "PDF"));
                words = if n("videos") + n("pictures") > 0 { format!("{words} {left}") } else { left };
            }
            this.pictures.again(Instant::now());
            this.say(words, cx);
        });
        cx.notify();
    }

    pub(super) fn picture_of(&self, e: &Value, role: &str) -> Option<Arc<Image>> {
        self.pictures.get(&pictures::name(&key(e), role)).cloned()
    }

    /// The evidence of the current version, each flag on its own.
    pub(super) fn evidence(&self, e: &Value) -> Vec<Flag> {
        let revision = e["revision"].as_u64().unwrap_or(0);
        let flag = |name, mark, text: String| Flag { name, mark, text };
        let checks: Vec<(&Value, &Value)> = self
            .access
            .iter()
            .filter(|a| !a["lastCheck"].is_null())
            .map(|a| (a, &a["lastCheck"]))
            .collect();
        let good = checks.iter().find(|(_, c)| {
            c["passed"] == true && c["expired"] != true && c["covered"].as_u64().unwrap_or(0) >= revision
        });
        let bad = checks.iter().find(|(_, c)| c["passed"] == false);
        let role = |id: &str| {
            self.coverage["targets"]
                .as_array()
                .and_then(|t| t.iter().find(|x| text(x, "targetId") == id))
                .map(|x| text(x, "role").to_string())
                .unwrap_or_default()
        };
        let copy = checks.iter().find(|(_, c)| {
            c["passed"] == true
                && c["covered"].as_u64().unwrap_or(0) >= revision
                && !matches!(role(text(c, "confirmedTarget")).as_str(), "" | "primary")
        });
        let replicas: Vec<&Value> = self.coverage["targets"]
            .as_array()
            .map(|t| t.iter().filter(|x| text(x, "role") != "primary").collect())
            .unwrap_or_default();
        let picture = self.picture_of(e, "thumbnail").is_some();
        // What this window asked for is newer than what the list was read with.
        let check = self.checked.get(text(e, "version")).unwrap_or(&e["checked"]);
        let read = ui::when(check["at"].as_i64().unwrap_or(0));
        vec![
            flag("Stored", Mark::Filled, "The service holds every part of the file and confirmed the length and checksum of each.".into()),
            flag("Catalog committed", Mark::Filled, format!("The signed history of the vault lists this version, at revision {revision}; this computer checked it.")),
            match (good, bad) {
                (Some((a, c)), _) => flag("Independently recoverable", Mark::Filled, format!(
                    "This computer read {} without the service and found everything up to revision {}, {}.",
                    text(a, "source"), c["covered"], ui::when(c["at"].as_i64().unwrap_or(0)))),
                (None, Some((a, c))) => flag("Independently recoverable", Mark::Failed, format!(
                    "The check of {} failed: {}.", text(a, "source"),
                    c["problem"].as_str().unwrap_or("an object is missing or damaged"))),
                (None, None) if self.access.is_empty() => flag("Independently recoverable", Mark::Hollow,
                    "No read path of your own is set up. Add one under Storage and copies.".into()),
                (None, None) => flag("Independently recoverable", Mark::Pending,
                    "The last check does not cover this version yet.".into()),
            },
            match check["ok"].as_bool() {
                Some(true) => flag("Verified", Mark::Filled, format!("This computer read every byte back {read} and found it as it was stored.")),
                Some(false) => flag("Verified", Mark::Failed, format!("This computer read the file back {read}: {}.", check["problem"].as_str().unwrap_or("it is damaged").trim_end_matches('.'))),
                None => flag("Verified", Mark::Hollow, "Not read back in full on this computer.".into()),
            },
            match copy {
                Some((a, c)) => flag("Backed up", Mark::Filled, format!(
                    "This computer checked the copy at {} up to revision {}.", text(a, "source"), c["covered"])),
                None if replicas.is_empty() => flag("Backed up", Mark::Hollow, "There is no second storage place.".into()),
                None => flag("Backed up", Mark::Pending, format!(
                    "The service reports a copy at {}. It counts once this computer has checked it.",
                    replicas.iter().map(|r| text(r, "targetId")).collect::<Vec<_>>().join(", "))),
            },
            flag("Preview ready", if picture { Mark::Filled } else { Mark::Hollow },
                if picture { "An encrypted preview exists. It says nothing about integrity.".into() }
                else if e["media"].is_null() { "This kind of file has no preview.".into() }
                else { "No preview yet. The file itself is not affected.".into() }),
        ]
    }

    /// Enter and the double click: into a folder, or a read-only copy of a
    /// file.
    pub(super) fn open(&mut self, e: &Value, window: &mut Window, cx: &mut Context<Self>) {
        if e["saving"] == true {
            return;
        }
        if is_folder(e) {
            self.open_folder(text(e, "id"), window, cx);
        } else if is_job(e) {
            self.go(View::Transfers, cx);
        } else {
            self.open_copy(e, cx);
        }
    }

    pub(super) fn preview(&mut self, e: &Value, cx: &mut Context<Self>) {
        self.list.selected = HashSet::from([text(e, "id").to_string()]);
        self.panel = true;
        cx.notify();
    }

    pub(super) fn download(&mut self, cx: &mut Context<Self>) {
        let what = self.list.picked().iter().map(|e| json!({"path": self.list.path_of(e)})).collect();
        self.download_these(what, cx);
    }

    /// Reads the present version of a file back in full.
    pub(super) fn verify(&mut self, e: &Value, cx: &mut Context<Self>) {
        let (id, name) = (text(e, "id").to_string(), text(e, "name").to_string());
        let job = format!("verify-{id}");
        if !self.running.insert(job.clone()) {
            return;
        }
        self.ask(json!({"op": "verify", "id": id}), cx, move |this, r, cx| {
            this.running.remove(&job);
            match r {
                Ok(v) => {
                    let at = v["at"].as_i64().unwrap_or_else(crate::ui::now);
                    let ok = v["verified"] == true;
                    this.checked.insert(text(&v, "version").into(), json!({"at": at, "ok": ok, "problem": v["problem"]}));
                    if ok {
                        this.say(format!("{name} was read back and is intact."), cx);
                    } else {
                        this.fail(&format!("{name} is damaged in the storage: {}", v["problem"].as_str().unwrap_or("it does not fit its digest")), cx);
                    }
                }
                Err(e) => this.fail(&e, cx),
            }
        });
        cx.notify();
    }

    pub(super) fn copy_paths(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.list.picked().iter().map(|e| self.list.path_of(e)).collect();
        if !paths.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(paths.join("\n")));
            self.say(if paths.len() == 1 { "The path is copied.".into() } else { format!("{} paths are copied.", paths.len()) }, cx);
        }
    }

    pub(super) fn list_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Behind a dialog or a menu no key changes anything.
        // A heading or a button over the list has its own keys.
        if self.covered() || !self.list_focus.is_focused(window) {
            return;
        }
        let m = e.keystroke.modifiers;
        let across = self.across();
        if !m.alt && !m.control && let Some(to) = self.list.step(&e.keystroke.key, across, self.grid) {
            if !self.list.rows.is_empty() {
                self.list.select(to, m.shift, false);
                self.scroll.scroll_to_item(self.list.cursor / across, ScrollStrategy::Nearest);
            }
            cx.stop_propagation();
            return cx.notify();
        }
        let now = Instant::now();
        let letter = e.keystroke.key_char.as_deref().filter(|c| !m.control && !m.alt && !m.platform && c.chars().all(|c| !c.is_control()));
        // A space belongs to a name that is being typed.
        if let Some(c) = letter && (c != " " || self.list.is_typing(now)) && !c.is_empty() {
            if self.list.type_ahead(c, now) {
                self.scroll.scroll_to_item(self.list.cursor / across, ScrollStrategy::Nearest);
            }
            cx.stop_propagation();
            return cx.notify();
        }
        let at = self.list.rows.get(self.list.cursor).cloned();
        match keys::in_list(&e.keystroke) {
            Some(InList::Open) => {
                if let Some(e) = at {
                    self.open(&e, window, cx);
                }
            }
            Some(InList::Preview) => {
                self.list.select(self.list.cursor, false, false);
                self.panel = !self.panel;
            }
            Some(InList::Rename) if self.can_write() && self.list.selected.len() == 1 => self.act(Act::Rename, window, cx),
            Some(InList::Menu) => {
                if self.list.selected.is_empty() {
                    self.list.select(self.list.cursor, false, false);
                }
                let left = self.width - self.page_width();
                self.open_actions(gpui::point(px((left + 60.) * self.scale), px(110. * self.scale)), window, cx);
            }
            Some(InList::Trash) if self.can_write() => self.trash_picked(cx),
            Some(InList::Up) => {
                let path = self.list.listing["path"].as_array().cloned().unwrap_or_default();
                if !path.is_empty() {
                    let up = path.len().checked_sub(2).map_or(text(&self.vault, "root").to_string(), |i| text(&path[i], "id").to_string());
                    self.open_folder(&up, window, cx);
                }
            }
            Some(InList::Undo) => self.undo_last(cx),
            Some(InList::All) => self.list.select_all(),
            Some(InList::CopyPath) => self.copy_paths(cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn toolbar(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let write = self.can_add();
        let picked = self.list.picked();
        let recent = self.view == View::Recent;
        let mut crumbs = vec![(self.title(), text(&self.vault, "root").to_string())];
        if self.list.ready() {
            crumbs.extend(self.list.listing["path"].as_array().into_iter().flatten().map(|c| (text(c, "name").into(), text(c, "id").into())));
        } else {
            // The path of a folder that is still being read is known.
            crumbs.extend(self.folders.path(&self.list.folder));
        }
        // The vault and the open folder always show; a long way between them
        // folds into a menu. Long names give way, the last one least.
        let last = crumbs.len() - 1;
        let folded: Vec<(String, String)> = if last > 2 { crumbs.drain(1..last).collect() } else { Vec::new() };
        let last = crumbs.len() - 1;
        let mut path = div().flex_1().min_w(em(0.)).flex().items_center().overflow_hidden();
        for (i, (name, id)) in crumbs.into_iter().enumerate() {
            if i > 0 {
                path = path.child(div().flex_none().text_color(t.text_2).child("/"));
            }
            if i == 1 && !folded.is_empty() {
                let folded = folded.clone();
                path = path
                    .child(button(t, "crumbs-more", "…", Kind::Quiet, true, cx.listener(move |this, c: &gpui::ClickEvent, w, cx| {
                        this.open_path(c.position() + gpui::point(px(-20. * this.scale), px(20. * this.scale)), &folded, w, cx)
                    })).aria_label("Folders between").px(em(5.)).text_color(t.text_2))
                    .child(div().flex_none().text_color(t.text_2).child("/"));
            }
            let words = div().min_w(em(0.)).truncate().child(name.clone());
            let into = id.clone();
            path = path.child(
                self.takes(ui::frame(t, ("crumb", i), name.into(), Kind::Quiet, true, cx.listener(move |this, _, w, cx| this.open_folder(&id, w, cx))), &into, t, cx)
                    .px(em(5.))
                    .min_w(em(30.))
                    .flex_shrink(if i == last { 1. } else { 8. })
                    .justify_start()
                    .when(i == last, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(i != last, |d| d.text_color(t.text_2))
                    .child(words),
            );
        }
        bar(t).pl(em(8.)).gap(em(4.))
            .child(self.ways(t, cx))
            .when(recent, |d| d.child(div().flex_1().min_w(em(0.)).pl(em(5.)).child(heading("Recent", 15.))))
            .when(!recent, |d| d.child(path))
            .when(!picked.is_empty(), |d| {
                let label = if picked.len() == 1 { "Actions".to_string() } else { format!("{} selected", picked.len()) };
                let spoken = format!("Actions for {}", ui::plural(picked.len(), "selected item"));
                d.child(button(t, "actions", label, Kind::Plain, true, cx.listener(|this, c: &gpui::ClickEvent, w, cx| this.open_actions(c.position() + gpui::point(px(-60. * this.scale), px(20. * this.scale)), w, cx))).aria_label(spoken))
            })
            .child(ui::unless(button(t, "upload", "Upload", Kind::Primary, write, cx.listener(|this, c: &gpui::ClickEvent, w, cx| this.open_upload(c.position() + gpui::point(px(-60. * this.scale), px(20. * this.scale)), w, cx))), write, self.cannot_add()))
            // In a narrow window it is in the menu of Upload.
            .when(self.page_width() >= 760., |d| d.child(ui::unless(button(t, "new-folder", "New folder", Kind::Plain, write, cx.listener(|this, _, _, cx| this.ask_name(Modal::NewFolder, cx))), write, self.cannot_add())))
            .child(div().flex_none().w(em(if self.page_width() >= 760. { 190. } else { 130. })).child(self.fields.search.clone()))
            .child(icon_button(t, "sort", "sort", self.sort_words(), cx.listener(|this, c: &gpui::ClickEvent, w, cx| this.open_sort(c.position() + gpui::point(px(-60. * this.scale), px(20. * this.scale)), w, cx))))
            .child(icon_button(t, "view", if self.grid { "list" } else { "grid" }, if self.grid { "Show as list" } else { "Show as grid" }, cx.listener(|this, _, _, cx| this.switch_grid(cx))))
            .into_any_element()
    }

    pub(super) fn files(&mut self, t: Theme, window: &Window, cx: &mut Context<Self>) -> El {
        let n = self.list.rows.len();
        let focused = self.list_focus.is_focused(window);
        self.pictures.frame();
        let body: El = if !self.list.ready() && self.list.found.is_none() {
            if !self.list.failed.is_empty() {
                let why = if self.online { self.list.failed.as_str() } else {
                    "This computer has not read this folder since it was unlocked. It goes on by itself when the service answers."
                };
                empty(t, "The folder is not here yet", why)
                    .child(button(t, "read-again", "Try again", Kind::Plain, true, cx.listener(|this, _, _, cx| this.load_folder(cx)))).into_any_element()
            } else if self.opened.elapsed() < SKELETON {
                div().flex_1().into_any_element()
            } else {
                div().p(em(12.)).flex().flex_col().gap(em(20.)).children((0..8).map(|_| div().h(em(10.)).w(em(260.)).rounded(em(4.)).bg(t.press()))).into_any_element()
            }
        } else if n == 0 {
            if self.view == View::Recent {
                let reading = self.list.found.as_ref().is_some_and(|f| f["reading"] == true);
                if reading { empty(t, "", "") } else { empty(t, "No files yet", "The newest files of the vault show here, from every device.") }
            } else if self.list.found.is_some() {
                empty(t, "Nothing matches", "The search looks at names, at the text of documents and at the tags of pictures, songs and videos, in the whole vault.")
            } else {
                empty(t, "This folder is empty", "Drop files here, or use Upload. They are encrypted on this computer before they are sent.")
            }.into_any_element()
        } else {
            let across = self.across();
            let grid = self.grid;
            uniform_list(if grid { "tiles" } else { "rows" }, n.div_ceil(across), cx.processor(move |this, range: Range<usize>, window, cx| {
                let n = this.list.rows.len();
                this.want(range.start * across..range.end * across, cx);
                range.map(|r| if grid {
                    div().h(em(TILE.1)).px(em(8.)).pt(em(8.)).flex().gap(em(8.))
                        .children((r * across..((r + 1) * across).min(n)).map(|i| this.tile(t, i, focused, window, cx)))
                        .into_any_element()
                } else {
                    this.row(t, r, focused, cx)
                }).collect::<Vec<_>>()
            }))
            .track_scroll(&self.scroll)
            .flex_1()
            .into_any_element()
        };
        let (sized, dated) = self.columns_shown();
        let head = |s: &str| div().text_color(t.text_2).text_size(em(12.)).child(s.to_string());
        div()
            .id("files")
            .role(Role::ListBox)
            .aria_label(if self.list.found.is_some() { "Search results" } else { "Files" })
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(Self::list_key))
            .on_hover(cx.listener(|this, on: &bool, _, cx| {
                if this.list.point(*on) {
                    cx.notify();
                }
            }))
            .when(self.can_add(), |d| d.drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(t.selected())))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, _, cx| this.dropped(dropped.0.to_vec(), cx)))
            .flex_1()
            .min_w(em(0.))
            .h_full()
            .flex()
            .flex_col()
            .when(self.view == View::Recent && !self.search_failed.is_empty(), |d| {
                d.child(bar(t).child(div().flex_1().min_w(em(0.)).truncate().text_color(t.failure).child(self.search_failed.clone()))
                    .child(button(t, "recent-again", "Try again", Kind::Plain, true, cx.listener(|this, _, _, cx| this.load_page(cx)))))
            })
            .when(self.view == View::Files && (self.list.found.is_some() || !self.search_failed.is_empty()), |d| {
                let coverage = self.list.found.as_ref().map(|f| &f["coverage"]);
                let failed = !self.search_failed.is_empty();
                let words = if failed { format!("The search failed: {}", self.search_failed) } else {
                    format!("{} on this device. Clear the search to add files.", matches(n, self.list.found.as_ref().and_then(|f| f["total"].as_u64())))
                };
                d.child(bar(t).child(map::spot(div().id("matches"), "matches", words.clone()).role(Role::Status).aria_label(words.clone()).flex_1().min_w(em(0.)).truncate().text_color(if failed { t.failure } else { t.text_2 }).child(words))
                    .when(self.may_narrow(), |d| d.child(ui::check(t, "only-here", "Only in this folder", self.only_here, cx.listener(|this, _, _, cx| {
                        this.only_here = !this.only_here;
                        this.run_search(cx);
                        cx.notify();
                    })).flex_none()))
                    .when(coverage.is_some_and(|c| c["indexed"] != c["total"]), |d| d.child("Some items are not indexed yet"))
                    .when(unread(coverage), |d| d.child(div().text_color(t.text_2).child(content_words(&coverage.expect("read")["content"]))))
                    .when(failed, |d| d.child(button(t, "search-again", "Try again", Kind::Plain, true, cx.listener(|this, _, _, cx| { this.run_search(cx); cx.notify() }))))
                    .child(button(t, "clear", "Clear search", Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx)))))
            })
            .children(self.uploading_strip(t))
            .when(n > 0 && !self.grid, |d| d.child(
                columns().h(em(28.)).border_b_1().border_color(t.border)
                    .child(div().flex_1().flex().child(self.sorter(t, "by-name", "Name", By::Name, cx)))
                    .child(div().w(em(84.)).child(head("Evidence")))
                    .when(sized, |d| d.child(div().w(em(84.)).flex().justify_end().child(self.sorter(t, "by-size", "Size", By::Size, cx))))
                    .when(dated, |d| d.child(div().w(em(150.)).flex().justify_end().child(self.sorter(t, "by-time", "Modified", By::Time, cx))))))
            .child(div().flex_1().min_h(em(0.)).flex().flex_col().when(self.searching, |d| d.opacity(0.6)).child(body))
            .into_any_element()
    }

    /// Whether the size and the time have room beside the name, which goes
    /// first.
    fn columns_shown(&self) -> (bool, bool) {
        (self.list_width() >= 480., self.list_width() >= 620.)
    }

    /// What a screen reader says of an item: its worst state first.
    pub(super) fn spoken(&self, e: &Value, flags: &[Flag]) -> String {
        let name = text(e, "name");
        if is_job(e) {
            let not_yet = if text(&e["job"], "state") == "complete" { "" } else { ", not in the vault yet" };
            return format!("{name}, {}{not_yet}", stopped_words(&e["job"]));
        }
        if is_folder(e) {
            return format!("Folder {name}{}", if e["saving"] == true { ", saving" } else { "" });
        }
        let f = self.list.facts.get(&key(e));
        let bytes = f.and_then(|f| f["size"].as_u64()).map(ui::size).unwrap_or_default();
        let at = f.and_then(|f| f["mtimeMs"].as_i64()).map(|m| ui::time(m / 1000)).unwrap_or_default();
        let worst = flags.iter().find(|f| f.mark == Mark::Failed).or(flags.iter().find(|f| f.mark == Mark::Pending));
        let conflict = if conflicts(e) { ". Conflict: two devices changed this file, and both are kept" } else { "" };
        let transfer = self.moving_words(e).map(|(words, _)| format!(". {words}")).unwrap_or_default();
        format!("{}. {name}, {bytes}, {at}{conflict}{transfer}", worst.map_or("Stored and committed".into(), |w| format!("{} {}", w.name, w.mark.word())))
    }

    /// The latest transfer of a file, unless it ended well: its state, with
    /// the reason when it is stalled, and whether it is. An upload into the
    /// open folder has a row of its own instead.
    fn moving_words(&self, e: &Value) -> Option<(String, bool)> {
        let j = transfers::latest(&self.jobs, text(e, "version"), &self.list.path_of(e))?;
        let own_row = self.list.found.is_none() && text(j, "direction") == "upload";
        (!own_row).then(|| (transfers::state_words(j), transfers::is_stuck(j)))
    }

    /// These words, beside the name of a row or the marks of a tile.
    fn moving(&self, t: Theme, i: usize, e: &Value) -> Option<El> {
        let (words, stuck) = self.moving_words(e)?;
        Some(map::spot(div().id(("moving", i)), ("moving", i), words.clone()).min_w(em(0.)).flex_shrink(100.).truncate().text_size(em(12.)).text_color(if stuck { t.pending } else { t.text_2 })
            .tooltip(ui::tip(words.clone())).child(words).into_any_element())
    }

    pub(super) fn row(&self, t: Theme, i: usize, focused: bool, cx: &mut Context<Self>) -> El {
        let e = &self.list.rows[i];
        if is_job(e) {
            return self.coming(t, i, focused, cx);
        }
        let (sized, dated) = self.columns_shown();
        let f = self.list.facts.get(&key(e));
        let name = text(e, "name").to_string();
        let folder = is_folder(e);
        let flags = if folder { Vec::new() } else { self.evidence(e) };
        let bytes = f.and_then(|f| f["size"].as_u64()).map(ui::size).unwrap_or_default();
        let at = f.and_then(|f| f["mtimeMs"].as_i64()).map(|m| ui::time(m / 1000)).unwrap_or_default();
        let picture = self.picture_of(e, "thumbnail");
        let spoken = self.spoken(e, &flags);
        self.item(t, i, focused, spoken, cx)
            .flex().items_center().gap(em(12.)).px(em(16.)).flex_none()
            .h(em(32.))
            .w_full()
            .child(
                div().flex_1().min_w(em(0.)).flex().items_center().gap(em(8.))
                    // Names start on one line, whether a picture or an icon is before them.
                    .child(div().size(em(22.)).flex_none().flex().items_center().justify_center().child(match picture {
                        Some(p) => img(p).size(em(22.)).object_fit(gpui::ObjectFit::Cover).rounded(em(3.)).overflow_hidden().flex_none().into_any_element(),
                        None => icon(if folder { "folder" } else { "file" }, t.text).into_any_element(),
                    }))
                    .child(div().truncate().child(name))
                    .when(e["saving"] == true, |d| d.child(div().text_color(t.text_2).text_size(em(12.)).child("Saving")))
                    .children(self.moving(t, i, e))
                    .children(e["within"].as_str().map(|w| div().flex_none().text_color(t.text_2).text_size(em(12.)).child(format!("in its {w}"))))
                    .when(self.list.found.is_some(), |d| {
                        let p = text(e, "path");
                        let folder = p.strip_suffix(text(e, "name")).unwrap_or(p);
                        let folder = if folder.len() > 1 { folder.trim_end_matches('/') } else { folder };
                        // A recent file also says when it came and from where.
                        let words = match e["at"].as_i64() {
                            Some(at) => format!("{folder}, {}{}", ui::ago(at), e["device"].as_str().map(|d| format!(" from {d}")).unwrap_or_default()),
                            None => folder.to_string(),
                        };
                        // The name keeps its room; the place gives way first.
                        d.child(div().min_w(em(0.)).flex_shrink(1000.).truncate().text_color(t.text_2).text_size(em(12.)).child(words))
                    })
                    .when(conflicts(e), |d| d.child(conflict_mark(t, i)))
                    .when(e["similar"] == true, |d| d.child(div().px(em(5.)).rounded(em(4.)).border_1().border_color(t.pending).text_color(t.pending).text_size(em(11.)).child("similar names"))),
            )
            .child(div().w(em(84.)).flex_none().child(ui::strip(t, &flags, false)))
            .when(sized, |d| d.child(div().w(em(84.)).flex_none().flex().justify_end().text_color(t.text_2).child(bytes)))
            .when(dated, |d| d.child(div().w(em(150.)).flex_none().flex().justify_end().text_color(t.text_2).child(at)))
            .into_any_element()
    }

    /// The row of a file on its way into this folder.
    fn coming(&self, t: Theme, i: usize, focused: bool, cx: &mut Context<Self>) -> El {
        let e = &self.list.rows[i];
        let color = if text(&e["job"], "state") == "failed" { t.failure } else { t.text_2 };
        self.item(t, i, focused, self.spoken(e, &[]), cx)
            .flex().items_center().gap(em(8.)).px(em(16.)).flex_none().h(em(32.)).w_full()
            .child(div().size(em(22.)).flex_none().flex().items_center().justify_center().child(icon("upload", t.text_2)))
            .child(div().min_w(em(0.)).truncate().text_color(t.text_2).child(text(e, "name").to_string()))
            // The name keeps its room; a long reason gives way first.
            .child(div().id(("coming", i)).min_w(em(0.)).flex_shrink(100.).truncate().text_size(em(12.)).text_color(color).tooltip(ui::tip(stopped_words(&e["job"]))).child(stopped_words(&e["job"])))
            .into_any_element()
    }

    /// Opens the player of this computer on the verified video and says
    /// which form of it plays.
    pub(super) fn play(&mut self, path: &str, original: bool, cx: &mut Context<Self>) {
        self.play_from(path, original, false, 0, cx);
    }

    /// Plays from a place in the video, where the player knows the place in
    /// an address.
    pub(super) fn play_at(&mut self, path: &str, seconds: u64, cx: &mut Context<Self>) {
        self.play_from(path, false, false, seconds, cx);
    }

    /// Plays the copy for a slow connection.
    fn play_low(&mut self, path: &str, cx: &mut Context<Self>) {
        self.play_from(path, false, true, 0, cx);
    }

    fn play_from(&mut self, path: &str, original: bool, low: bool, seconds: u64, cx: &mut Context<Self>) {
        let request = json!({"op": "play", "path": path, "original": original, "low": low});
        self.ask(request, cx, move |this, r, cx| match r {
            Ok(v) => {
                let bytes = ui::size(v["size"].as_u64().unwrap_or(0));
                this.say(
                    if v["playing"] == "copy" {
                        let form = if v["low"] == true { "copy for a slow connection" } else { "streaming copy" };
                        format!("Playing the {form}, {} by {}, {bytes}.", v["width"], v["height"])
                    } else {
                        format!("Playing the original, {bytes}.")
                    },
                    cx,
                );
                let url = text(&v, "url");
                cx.open_url(&if seconds > 0 { format!("{url}#t={seconds}") } else { url.into() });
            }
            Err(e) => this.fail(&e, cx),
        });
    }

    pub(super) fn side(&mut self, t: Theme, cx: &mut Context<Self>) -> El {
        let picked = self.list.picked();
        let one = (picked.len() == 1).then(|| picked[0].clone());
        let title = one.as_ref().map_or("Preview".to_string(), |e| text(e, "name").into());
        let marks = one.as_ref().filter(|e| !is_folder(e)).map(|e| self.evidence(e));
        let mut body = div().id("side").overflow_y_scroll().flex_1().p(em(12.)).flex().flex_col().gap(em(14.));
        match one.filter(|e| !is_folder(e)) {
            None => body = body.child(div().text_color(t.text_2).child(if picked.len() > 1 { format!("{} items selected.", picked.len()) } else { "Select a file to see it here.".into() })),
            Some(e) => {
                let video = e["media"] == "video-poster";
                let role = if video { "poster" } else { "preview" };
                if !e["media"].is_null() {
                    self.want_picture(&e, role, cx);
                }
                let picture = self.picture_of(&e, role);
                let track = if video { self.track(t, &e, cx) } else { None };
                let moment = if video { self.moment(&e) } else { None };
                let flags = self.evidence(&e);
                let f = self.list.facts.get(&key(&e)).cloned().unwrap_or(Value::Null);
                let path = self.list.path_of(&e);
                let (whole, of, small) = (path.clone(), path.clone(), path.clone());
                let makes = !e["media"].is_null() && !self.unpictured.contains_key(&pictures::name(&key(&e), role)) && self.can_write();
                let (entry, opened, read) = (e.clone(), e.clone(), e.clone());
                let reading = self.runs(&format!("verify-{}", text(&e, "id")));
                let write = self.can_write() && e["saving"] != true;
                let versions = match e["versions"].as_u64() { Some(n) if n > 1 => format!("{n} versions"), _ => "Versions".into() };
                let transfer = transfers::latest(&self.jobs, text(&e, "version"), &self.list.path_of(&e)).map(|j| (transfers::state_words(j), transfers::is_stuck(j)));
                let act = |id: &'static str, label: &'static str, act: Act, cx: &mut Context<Self>| button(t, id, label, Kind::Quiet, true, cx.listener(move |this, _, w, cx| this.act(act.clone(), w, cx)));
                body = body
                    .child(div().h(em(200.)).flex_none().rounded(em(6.)).bg(t.sunken).flex().items_center().justify_center().overflow_hidden().child(match (moment, picture) {
                        (Some(m), _) => m,
                        (_, Some(p)) => img(p).size_full().object_fit(gpui::ObjectFit::Contain).into_any_element(),
                        (_, None) => div().w_full().p(em(16.)).flex().flex_col().items_center().gap(em(10.)).text_color(t.text_2)
                            // The full width makes a long reason wrap.
                            .child(map::spot(div().id("no-picture"), "no-picture", "").role(Role::Label).aria_label(self.no_picture(&e, role)).w_full().text_center().child(self.no_picture(&e, role)))
                            .when(makes, |d| d.child(ui::unless(button(t, "make-previews", if self.runs("make-previews") { "Asking…" } else { "Make it now" }, Kind::Plain, self.online && !self.runs("make-previews"), cx.listener(move |this, _, _, cx| this.make_previews(of.clone(), cx))), self.online, AWAY)))
                            .into_any_element(),
                    }))
                    .children(track)
                    .child(row()
                        .child(ui::unless(button(t, "side-open", "Open a read-only copy", if video { Kind::Plain } else { Kind::Primary }, self.online, cx.listener(move |this, _, _, cx| this.open_copy(&opened, cx))), self.online, AWAY))
                        .when(video, |d| d.child(ui::unless(button(t, "play", "Play", Kind::Plain, self.online, cx.listener(move |this, _, _, cx| {
                            this.play(&path, false, cx);
                        })), self.online, AWAY)))
                        .when(video, |d| d.child(ui::unless(button(t, "play-low", "Play for a slow connection", Kind::Plain, self.online, cx.listener(move |this, _, _, cx| {
                            this.play_low(&small, cx);
                        })), self.online, AWAY)))
                        .when(video, |d| d.child(ui::unless(button(t, "play-original", "Play original", Kind::Plain, self.online, cx.listener(move |this, _, _, cx| {
                            this.play(&whole, true, cx);
                        })), self.online, AWAY)))
                        .child(ui::unless(button(t, "side-download", "Download", Kind::Plain, self.online, cx.listener(|this, _, _, cx| this.download(cx))), self.online, AWAY))
                        .child(button(t, "versions", versions, Kind::Plain, true, cx.listener(move |this, _, _, cx| this.show_versions(&entry, cx)))))
                    .when(conflicts(&e), |d| d.child(div().text_color(t.text_2).child(CONFLICT)))
                    .when_some(transfer, |d, (words, stuck)| d.child(map::spot(div().id("side-transfer"), "side-transfer", words.clone()).role(Role::Label).aria_label(words.clone()).text_color(if stuck { t.pending } else { t.text_2 }).child(words)))
                    .child(facts_beside(t, 60., vec![
                        ("Size", f["size"].as_u64().map(ui::size).unwrap_or_default()),
                        ("Modified", f["mtimeMs"].as_i64().map(|m| ui::when(m / 1000)).unwrap_or_default()),
                        ("Revision", e["revision"].to_string()),
                    ]))
                    .when(write, |d| d.child(row().gap(em(2.)).ml(em(-8.))
                        .child(act("side-rename", "Rename", Act::Rename, cx))
                        .child(act("side-move", "Move", Act::Move, cx))
                        .child(act("side-trash", "Move to trash", Act::Trash, cx))))
                    .child(row().child(div().flex_1().child(heading("Evidence", 13.)))
                        .child(ui::unless(button(t, "verify", if reading { "Reading it back…" } else { "Verify now" }, Kind::Plain, self.online && !reading, cx.listener(move |this, _, _, cx| this.verify(&read, cx))), self.online, AWAY)))
                    .children(flags.iter().enumerate().map(|(i, f)| {
                        div().flex().gap(em(8.))
                            .child(div().pt(em(3.)).child(ui::glyph(t, i, f.mark, true, 13.)))
                            .child(div().flex_1().min_w(em(0.)).flex().flex_col()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(if f.mark == Mark::Filled { f.name.to_string() } else { format!("{}: {}", f.name, f.mark.word()) }))
                                .child(div().text_color(t.text_2).child(f.text.clone())))
                    }));
            }
        }
        div().id("panel").role(Role::Complementary).aria_label("Preview").w(em(PANEL.min(self.page_width())))
            // Over the list where there is no room beside it.
            .when(self.over(), |d| d.absolute().top_0().right_0().occlude().shadow_lg()).flex_none().h_full().flex().flex_col().bg(t.surface).border_l_1().border_color(t.border)
            // The whole name, on as many lines as it needs, up to eight.
            .child(bar(t).h_auto().min_h(em(44.)).py(em(8.))
                .child(map::spot(div().id("panel-name"), "panel-name", title.clone()).flex_1().min_w(em(0.)).line_clamp(8).font_weight(FontWeight::SEMIBOLD).child(title))
                .when_some(marks, |d, m| d.child(ui::strip(t, &m, true)))
                .child(icon_button(t, "close-panel", "close", "Close the preview", cx.listener(|this, _, _, cx| { this.panel = false; cx.notify() }))))
            .child(body)
            .into_any_element()
    }

    /// How many items stand beside each other.
    pub(super) fn across(&self) -> usize {
        if !self.grid {
            return 1;
        }
        let room = self.list_width() - 16.;
        ((room / TILE.0) as usize).max(1)
    }

    /// What a row and a tile share: the role, the selection and the mouse.
    pub(super) fn item(&self, t: Theme, i: usize, focused: bool, spoken: String, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let e = &self.list.rows[i];
        let on = self.list.selected.contains(text(e, "id"));
        let entry = e.clone();
        let base = map::spot(div().id(("row", i)), ("row", i), spoken.clone());
        let base = self.carries(base, e);
        let base = if is_folder(e) { self.takes(base, text(e, "id"), t, cx) } else { base };
        base
            .role(Role::ListBoxOption)
            .aria_label(spoken)
            .aria_selected(on)
            .aria_position_in_set(i + 1)
            .aria_size_of_set(self.list.rows.len())
            .border_1()
            .border_color(gpui::transparent_black())
            .when(focused && self.list.cursor == i, |d| ui::ring(d, t.accent))
            .when(on, |d| d.bg(t.selected()))
            .when(!on, |d| d.hover(move |s| s.bg(t.hover())))
            .when(self.list.cursor == i, |d| d.aria_active_descendant())
            .when(e["saving"] == true, |d| d.opacity(0.65))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |this, m: &gpui::MouseDownEvent, w, cx| {
                if this.list.rows.get(i).is_some_and(|e| !this.list.selected.contains(text(e, "id"))) {
                    this.list.select(i, false, false);
                }
                this.list.cursor = i;
                // The list would take the focus back from the menu.
                w.prevent_default();
                cx.stop_propagation();
                this.open_actions(m.position, w, cx);
            }))
            .on_click(cx.listener(move |this, c: &gpui::ClickEvent, w, cx| {
                let m = c.modifiers();
                this.list.select(i, m.shift, m.control);
                w.focus(&this.list_focus.clone(), cx);
                if c.click_count() == 2 {
                    this.open(&entry, w, cx);
                }
                cx.notify();
            }))
    }

    pub(super) fn tile(&self, t: Theme, i: usize, focused: bool, window: &Window, cx: &mut Context<Self>) -> El {
        let e = &self.list.rows[i];
        let (folder, coming) = (is_folder(e), is_job(e));
        let flags = if folder || coming { Vec::new() } else { self.evidence(e) };
        let picture = self.picture_of(e, "thumbnail");
        let style = window.text_style();
        let name = shorten(text(e, "name"), TILE.0 - 24., |s| {
            let run = gpui::TextRun { len: s.len(), font: style.font(), color: t.text, background_color: None, underline: None, strikethrough: None };
            f32::from(window.text_system().shape_line(s.to_string().into(), px(ui::BASE * self.scale), &[run], None).width()) / self.scale
        });
        let spoken = self.spoken(e, &flags);
        self.item(t, i, focused, spoken, cx)
            .w(em(TILE.0 - 8.)).h(em(TILE.1 - 8.)).p(em(7.)).rounded(em(6.)).flex().flex_col().gap(em(6.))
            .child(div().h(em(124.)).flex_none().rounded(em(4.)).bg(t.sunken).flex().items_center().justify_center().overflow_hidden().child(match picture {
                Some(p) => img(p).size_full().object_fit(gpui::ObjectFit::Contain).into_any_element(),
                None => gpui::svg().path(if folder { "folder" } else if coming { "upload" } else { "file" }).size(em(34.)).text_color(t.text_2).into_any_element(),
            }))
            .child(div().w_full().whitespace_nowrap().overflow_hidden().child(name))
            .when(coming, |d| d.child(div().h(em(12.)).text_size(em(12.)).line_height(em(12.)).text_color(t.text_2).truncate().child(stopped_words(&e["job"]))))
            .when(!coming, |d| d.child(div().h(em(12.)).flex().items_center().gap(em(8.)).when(!folder, |d| d.child(ui::strip(t, &flags, false))).when(conflicts(e), |d| d.child(conflict_mark(t, i))).children(self.moving(t, i, e))))
            .into_any_element()
    }

    /// How the files are sorted, for the button that changes it.
    fn sort_words(&self) -> String {
        let Some((by, down)) = self.list.order() else {
            return if self.view == View::Recent { "The newest first".into() } else { "The best matches first".into() };
        };
        format!("Sorted by {}, {}", by_words(by).to_lowercase(), match (by, down) {
            (By::Name, false) => "from A to Z", (By::Name, true) => "from Z to A",
            (By::Size, false) => "small ones first", (By::Size, true) => "large ones first",
            (By::Time, false) => "old ones first", (By::Time, true) => "new ones first",
        })
    }

    /// A heading that sorts by its column.
    pub(super) fn sorter(&self, t: Theme, id: &'static str, label: &'static str, by: By, cx: &mut Context<Self>) -> El {
        let mine = self.list.order().filter(|o| o.0 == by).map(|o| o.1);
        let arrow = match mine { Some(true) => " ↓", Some(false) => " ↑", None => "" };
        let spoken = match mine { Some(true) => format!("Sort by {label}, now downwards"), Some(false) => format!("Sort by {label}, now upwards"), None => format!("Sort by {label}") };
        map::spot(div().id(id), id, spoken.clone()).role(Role::Button).aria_label(spoken).tab_index(0).cursor_pointer()
            .rounded(em(4.)).border_1().border_color(gpui::transparent_black()).focus_visible(move |s| ui::ring(s, t.accent)).text_color(t.text_2).text_size(em(12.))
            .hover(move |s| s.text_color(t.text))
            .on_click(cx.listener(move |this, _, _, cx| this.sort_by(by, cx)))
            .child(format!("{label}{arrow}"))
            .into_any_element()
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_list_says_that_there_are_more() {
        assert_eq!(matches(200, Some(1340)), "The first 200 of 1340 matches");
        assert_eq!(matches(3, Some(3)), "3 matches");
        assert_eq!(matches(1, None), "1 match");
    }

    #[test]
    fn a_long_name_keeps_its_end() {
        let wide = |s: &str| s.chars().count() as f32;
        assert_eq!(shorten("IMG_1532.jpg", 20., wide), "IMG_1532.jpg");
        assert_eq!(shorten("IMG_20260704_181500_1532.jpg", 20., wide), "IMG_202607…_1532.jpg");
        assert_eq!(shorten("abcdefghijklmnop", 5., wide), "…mnop");
    }
}

/// Files whose content could be searched and is not indexed yet.
fn unread(coverage: Option<&Value>) -> bool {
    coverage.is_some_and(|c| c["content"]["indexed"].as_u64() < c["content"]["covered"].as_u64())
}

pub(super) fn content_words(c: &Value) -> String {
    let n = |k: &str| c[k].as_u64().unwrap_or(0);
    let cut = if n("cut") > 0 { format!(", of {} of them only the beginning", n("cut")) } else { String::new() };
    format!("The content of {} of {} files is indexed{cut}", n("indexed"), n("covered"))
}

/// Whether a search may find more in a moment, as the index still grows.
pub(super) fn index_moves(found: &Value) -> bool {
    let i = &found["index"];
    i["reading"] == true || i["rebuilding"] == true || unread(Some(&found["coverage"]))
}
