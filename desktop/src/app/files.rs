//! What the files on screen need: their facts, pictures and evidence, the
//! keys of their list, and the player.

use super::*;
use super::browse::Act;

/// How long a folder may take before the skeleton shows.
pub(super) const SKELETON: Duration = Duration::from_millis(120);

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
pub(super) fn matches(shown: usize, all: Option<u64>) -> String {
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
pub(super) fn stopped_words(j: &Value) -> String {
    let reason = text(j, "reason");
    if transfers::is_stuck(j) && !reason.is_empty() { format!("{}: {reason}", coming_words(j)) } else { coming_words(j) }
}

/// What the mark of a conflict means, and what ends it.
pub(super) const CONFLICT: &str = "Two devices changed this file at the same time, and both versions are kept. The mark goes when you rename or delete this one.";

/// A file that stands beside another one because two devices changed it.
pub(super) fn conflicts(e: &Value) -> bool {
    e["conflict"] == true && !is_folder(e)
}

/// A quiet mark beside a name. A screen reader hears it with its row.
pub(super) fn badge(t: Theme, id: (&'static str, usize), words: &'static str, why: Option<&'static str>) -> El {
    map::spot(div().id(id), id, "").flex_none().px(em(4.)).rounded(em(4.)).border_1().border_color(t.mark.opacity(0.6)).text_color(t.soft).text_size(em(11.)).line_height(em(14.)).font_weight(FontWeight::NORMAL)
        .when_some(why, |d, why| d.tooltip(ui::tip(why))).child(words).into_any_element()
}

/// Why the daemon has no picture and expects none.
fn why_none(v: &Value) -> String {
    if v["missing"] == "poppler-utils" {
        return "The browser can show this PDF. For a preview of its first page here, install poppler\u{2011}utils on this computer.".into();
    }
    format!("There is no preview: {}. The file itself is not affected.", text(v, "reason").trim_end_matches('.'))
}

impl Drive {
    /// Files may be added to the folder that is on screen, and only there.
    pub(super) fn can_add(&self) -> bool {
        self.view == View::Files && self.can_write() && self.list.ready() && self.list.found.is_none()
    }

    /// Sizes, times and pictures of the rows in view.
    pub(super) fn want(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        if matches!(self.view, View::Trash | View::Shared) {
            return;
        }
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
        if matches!(self.view, View::Trash | View::Shared) {
            return;
        }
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
    pub(super) fn no_picture(&self, e: &Value, role: &str) -> String {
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
        if e["saving"] == true || self.view == View::Trash {
            return;
        }
        if text(e, "kind") == "share" {
            return self.open_share(text(e, "id"), cx);
        }
        if is_folder(e) {
            self.open_folder(text(e, "id"), window, cx);
        } else if is_job(e) {
            self.go(View::Transfers, cx);
        } else {
            self.open_copy(e, cx);
        }
    }

    /// A file over the whole window.
    pub(super) fn preview(&mut self, e: &Value, window: &mut Window, cx: &mut Context<Self>) {
        self.list.selected = HashSet::from([text(e, "id").to_string()]);
        if let Some(i) = self.list.rows.iter().position(|r| text(r, "id") == text(e, "id")) {
            self.list.select(i, false, false);
        }
        self.from_tiles = false;
        self.show_full(window, cx);
    }

    pub(super) fn download(&mut self, cx: &mut Context<Self>) {
        let what = self.aim().iter().map(|e| json!({"path": self.list.path_of(e)})).collect();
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
        let paths: Vec<String> = self.aim().iter().map(|e| self.list.path_of(e)).collect();
        if !paths.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(paths.join("\n")));
            self.say(if paths.len() == 1 { "The path is copied.".into() } else { format!("{} paths are copied.", paths.len()) }, cx);
        }
    }

    /// Brings the row and the tile under the keyboard into view.
    pub(super) fn follow_cursor(&mut self) {
        self.scroll.scroll_to_item(self.list.cursor, ScrollStrategy::Nearest);
        self.tile_scroll.scroll_to_item(self.list.cursor / self.across().max(1), ScrollStrategy::Nearest);
    }

    /// The keys of the columns, and of the tiles above them.
    pub(super) fn list_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Behind a dialog or a menu no key changes anything.
        // A heading or a button over the list has its own keys.
        let tiles = self.tile_focus.is_focused(window);
        if self.covered() || self.full || !tiles && !self.list_focus.is_focused(window) {
            return;
        }
        let m = e.keystroke.modifiers;
        let grid = tiles && self.tiles;
        let across = if tiles { self.across() } else { 1 };
        if !m.alt && !m.control && let Some(to) = self.list.step(&e.keystroke.key, across, grid) {
            if !self.list.rows.is_empty() {
                self.list.select(to, m.shift, false);
                self.from_tiles = tiles;
                self.follow_cursor();
            }
            cx.stop_propagation();
            return cx.notify();
        }
        if !m.modified() && !tiles && matches!(e.keystroke.key.as_str(), "left" | "right") {
            cx.stop_propagation();
            return self.go_across(e.keystroke.key == "right", window, cx);
        }
        let now = Instant::now();
        if e.keystroke.key == "/" && !m.control && !m.alt && !self.list.is_typing(now) {
            let f = self.fields.search.read(cx).focus_handle_of();
            window.focus(&f, cx);
            cx.stop_propagation();
            return cx.notify();
        }
        let letter = e.keystroke.key_char.as_deref().filter(|c| !m.control && !m.alt && !m.platform && c.chars().all(|c| !c.is_control()));
        // A space belongs to a name that is being typed.
        if let Some(c) = letter && (c != " " || self.list.is_typing(now)) && !c.is_empty() {
            if self.list.type_ahead(c, now) {
                self.from_tiles = tiles;
                self.follow_cursor();
            }
            cx.stop_propagation();
            return cx.notify();
        }
        let at = self.list.rows.get(self.list.cursor).cloned();
        let trash = self.view == View::Trash;
        let files = !trash && self.view != View::Shared;
        match keys::in_list(&e.keystroke) {
            Some(InList::Open) => {
                if let Some(e) = at {
                    self.open(&e, window, cx);
                }
            }
            Some(InList::Preview) => {
                self.list.select(self.list.cursor, false, false);
                if self.shown_file().is_some() {
                    self.show_full(window, cx);
                }
            }
            Some(InList::Rename) if files && self.can_write() && self.list.selected.len() == 1 => self.act(Act::Rename, window, cx),
            Some(InList::Menu) => {
                if self.list.selected.is_empty() {
                    self.list.select(self.list.cursor, false, false);
                }
                let down = if self.slim() { 140. } else { self.height - FOOT - self.halves().1 + 60. };
                let left = self.above().len() as f32 * self.column_width() + 60.;
                self.open_actions(gpui::point(px(left.min(self.width - 240.) * self.scale), px(down * self.scale)), window, cx);
            }
            Some(InList::Trash) if trash && self.owner() && self.online => self.purge_many(false, cx),
            Some(InList::Trash) if files && self.can_write() => self.trash_picked(cx),
            Some(InList::Up) if self.view == View::Files => self.go_across(false, window, cx),
            Some(InList::Undo) => self.undo_last(cx),
            Some(InList::All) => {
                self.list.select_all();
                self.from_tiles = tiles;
            }
            Some(InList::CopyPath) if files => self.copy_paths(cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Into the folder under the keyboard, or to the one above, in which the
    /// folder that was left is selected.
    fn go_across(&mut self, into: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != View::Files || self.list.found.is_some() && !into {
            return;
        }
        if into {
            if let Some(e) = self.list.rows.get(self.list.cursor).filter(|e| is_folder(e) && self.list.selected.contains(text(e, "id"))).cloned() {
                self.open_folder(text(&e, "id"), window, cx);
                self.list.show_first();
            }
            return;
        }
        let path = self.list.listing["path"].as_array().cloned().unwrap_or_default();
        let Some(left) = path.last() else { return };
        let left = text(left, "id").to_string();
        let up = path.len().checked_sub(2).map_or(text(&self.vault, "root").to_string(), |i| text(&path[i], "id").to_string());
        self.open_folder(&up, window, cx);
        self.list.show(&left);
    }

    /// What a screen reader says of an item: its worst state first.
    pub(super) fn spoken(&self, e: &Value, flags: &[Flag]) -> String {
        let name = text(e, "name");
        if is_job(e) {
            let not_yet = if text(&e["job"], "state") == "complete" { "" } else { ", not in the vault yet" };
            return format!("{name}, {}{not_yet}", stopped_words(&e["job"]));
        }
        if text(e, "kind") == "share" {
            return format!("{name}, {}", text(e, "note"));
        }
        if self.view == View::Trash {
            return format!("{name}, {}", self.place_words(e).unwrap_or_default());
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
        let within = if self.list.found.is_some() { format!(". In {}", self.folder_of(e)) } else { String::new() };
        format!("{}. {name}, {bytes}, {at}{conflict}{transfer}{within}", worst.map_or("Stored and committed".into(), |w| format!("{} {}", w.name, w.mark.word())))
    }

    /// The latest transfer of a file, unless it ended well: its state, with
    /// the reason when it is stalled, and whether it is. An upload into the
    /// open folder has a row of its own instead.
    pub(super) fn moving_words(&self, e: &Value) -> Option<(String, bool)> {
        let j = transfers::latest(&self.jobs, text(e, "version"), &self.list.path_of(e))?;
        let own_row = self.list.found.is_none() && text(j, "direction") == "upload";
        (!own_row).then(|| (transfers::state_words(j), transfers::is_stuck(j)))
    }

    /// These words, beside the name of a row or the marks of a tile.
    pub(super) fn moving(&self, t: Theme, i: usize, e: &Value) -> Option<El> {
        let (words, stuck) = self.moving_words(e)?;
        Some(map::spot(div().id(("moving", i)), ("moving", i), words.clone()).min_w(em(0.)).flex_shrink(100.).flex().items_center().gap(em(8.)).text_size(em(12.)).font_weight(FontWeight::NORMAL)
            .tooltip(ui::tip(words.clone())).when(stuck, |d| d.child(ui::lamp(t.pending))).child(div().min_w(em(0.)).truncate().child(words)).into_any_element())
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
    pub(super) fn play_low(&mut self, path: &str, cx: &mut Context<Self>) {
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
}

/// Files whose content could be searched and is not indexed yet.
pub(super) fn unread(coverage: Option<&Value>) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_list_says_that_there_are_more() {
        assert_eq!(matches(200, Some(1340)), "The first 200 of 1340 matches");
        assert_eq!(matches(3, Some(3)), "3 matches");
        assert_eq!(matches(1, None), "1 match");
    }
}
