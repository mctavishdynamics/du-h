//! The file list, its toolbar and the preview beside it.

use super::*;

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
fn picture(v: Value) -> Option<Arc<Image>> {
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

impl Drive {
    /// Back and Forward, at the start of every surface.
    pub(super) fn ways(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let way = |id: &'static str, icon_name: &'static str, label: &'static str, back: bool, cx: &mut Context<Self>| {
            ui::frame(t, id, label.into(), Kind::Quiet, self.trail.leads(back), cx.listener(move |this, _, w, cx| this.travel(back, w, cx)))
                .px(px(5.)).child(icon(icon_name, t.text_2))
        };
        div().flex_none().flex().child(way("back-way", "left", "Back", true, cx)).child(way("forward-way", "right", "Forward", false, cx)).into_any_element()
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
        if self.list.sort.0 != By::Name && self.list.found.is_none() {
            self.want_facts(self.list.rows.clone(), cx);
        }
    }

    fn sort_by(&mut self, by: By, cx: &mut Context<Self>) {
        self.list.sort_by(by);
        self.want_all(cx);
        cx.notify();
    }

    pub(super) fn want_facts(&mut self, mut rows: Vec<Value>, cx: &mut Context<Self>) {
        rows.retain(|e| !is_folder(e) && !self.list.asked.contains(&key(e)));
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
                if this.list.sort.0 != By::Name {
                    this.list.arrange();
                }
            }
        });
    }

    fn want_picture(&mut self, e: &Value, role: &'static str, cx: &mut Context<Self>) {
        let job = pictures::Job { id: pictures::name(&key(e), role), path: self.list.path_of(e), role };
        self.pictures.want(job, Instant::now());
        // After the frame it is known what is in view.
        cx.spawn(async move |this, cx| this.update(cx, |this, cx| this.fetch_pictures(cx)).ok()).detach();
    }

    /// Sends the next requests for pictures, a few at a time.
    pub(super) fn fetch_pictures(&mut self, cx: &mut Context<Self>) {
        while let Some(job) = self.pictures.next() {
            let ticket = self.requests.ticket(None);
            let answer = self.call(json!({"op": "preview-data", "path": job.path, "role": job.role}), |r| r.ok().and_then(picture));
            cx.spawn(async move |this, cx| {
                let picture = answer.await.ok().flatten();
                this.update(cx, |this, cx| {
                    if this.requests.accept(ticket) {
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

    fn picture_of(&self, e: &Value, role: &str) -> Option<Arc<Image>> {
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
            flag("Verified", Mark::Hollow, "Not read back in full on this computer.".into()),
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

    pub(super) fn open(&mut self, e: &Value, window: &mut Window, cx: &mut Context<Self>) {
        if e["saving"] == true && is_folder(e) {
            return;
        }
        if is_folder(e) {
            self.open_folder(text(e, "id"), window, cx);
        } else {
            self.list.selected = HashSet::from([text(e, "id").to_string()]);
            self.panel = true;
            cx.notify();
        }
    }

    pub(super) fn download(&mut self, cx: &mut Context<Self>) {
        let files: Vec<String> = self.list.picked().iter().map(|e| self.list.path_of(e)).collect();
        if files.is_empty() {
            return;
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download here".into()),
        });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(dir))) => {
                    for f in files {
                        this.ask(json!({"op": "download", "path": f, "dest": dir[0]}), cx, |this, r, cx| {
                            if let Err(e) = r {
                                this.fail(&e, cx);
                            }
                        });
                    }
                    this.say("Downloading. A file that exists there is never replaced.", cx);
                }
                Ok(Err(e)) => this.fail(&format!("the file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn list_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Behind a dialog or a menu no key changes anything.
        if self.covered() {
            return;
        }
        let m = e.keystroke.modifiers;
        let across = self.across(window);
        if let Some(to) = self.list.step(&e.keystroke.key, across, self.grid) {
            if !self.list.rows.is_empty() {
                self.list.select(to, m.shift, false);
                self.scroll.scroll_to_item(self.list.cursor / across, ScrollStrategy::Nearest);
            }
            cx.stop_propagation();
            return cx.notify();
        }
        let at = self.list.rows.get(self.list.cursor).cloned();
        match e.keystroke.key.as_str() {
            "enter" => {
                if let Some(e) = at {
                    self.open(&e, window, cx);
                }
            }
            "space" => {
                self.list.select(self.list.cursor, false, false);
                self.panel = !self.panel;
            }
            "f2" if self.can_write() && self.list.selected.len() == 1 => {
                if let Some(e) = self.list.picked().first() {
                    let modal = Modal::Rename { id: text(e, "id").into(), name: text(e, "name").into() };
                    self.ask_name(modal, cx);
                }
            }
            "menu" | "f10" if e.keystroke.key == "menu" || m.shift => {
                if self.list.selected.is_empty() {
                    self.list.select(self.list.cursor, false, false);
                }
                self.open_actions(gpui::point(px(300.), px(110.)), window, cx);
            }
            "delete" if self.can_write() => self.trash_picked(cx),
            "backspace" => {
                let path = self.list.listing["path"].as_array().cloned().unwrap_or_default();
                if !path.is_empty() {
                    let up = path.len().checked_sub(2).map_or(text(&self.vault, "root").to_string(), |i| text(&path[i], "id").to_string());
                    self.open_folder(&up, window, cx);
                }
            }
            "z" if m.control => self.undo_last(cx),
            "a" if m.control => self.list.select_all(),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn toolbar(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let write = self.can_add();
        let picked = self.list.picked();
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
        let mut path = div().flex_1().min_w(px(0.)).flex().items_center().overflow_hidden();
        for (i, (name, id)) in crumbs.into_iter().enumerate() {
            if i > 0 {
                path = path.child(div().flex_none().text_color(t.text_2).child("/"));
            }
            if i == 1 && !folded.is_empty() {
                let folded = folded.clone();
                path = path
                    .child(button(t, "crumbs-more", "…", Kind::Quiet, true, cx.listener(move |this, c: &gpui::ClickEvent, w, cx| {
                        this.open_path(c.position() + gpui::point(px(-20.), px(20.)), &folded, w, cx)
                    })).aria_label("Folders between").px(px(5.)).text_color(t.text_2))
                    .child(div().flex_none().text_color(t.text_2).child("/"));
            }
            let words = div().min_w(px(0.)).truncate().child(name.clone());
            path = path.child(
                ui::frame(t, ("crumb", i), name.into(), Kind::Quiet, true, cx.listener(move |this, _, w, cx| this.open_folder(&id, w, cx)))
                    .px(px(5.))
                    .min_w(px(30.))
                    .flex_shrink(if i == last { 1. } else { 8. })
                    .justify_start()
                    .when(i == last, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(i != last, |d| d.text_color(t.text_2))
                    .child(words),
            );
        }
        bar(t).pl(px(8.)).gap(px(4.))
            .child(self.ways(t, cx))
            .child(path)
            .when(!picked.is_empty(), |d| {
                let label = if picked.len() == 1 { "Actions".to_string() } else { format!("{} selected", picked.len()) };
                let spoken = format!("Actions for {}", ui::plural(picked.len(), "selected item"));
                d.child(button(t, "actions", label, Kind::Plain, true, cx.listener(|this, c: &gpui::ClickEvent, w, cx| this.open_actions(c.position() + gpui::point(px(-60.), px(20.)), w, cx))).aria_label(spoken))
            })
            .child(ui::unless(button(t, "upload", "Upload", Kind::Primary, write, cx.listener(|this, c: &gpui::ClickEvent, w, cx| this.open_upload(c.position() + gpui::point(px(-60.), px(20.)), w, cx))), write, self.cannot_add()))
            .child(ui::unless(button(t, "new-folder", "New folder", Kind::Plain, write, cx.listener(|this, _, _, cx| this.ask_name(Modal::NewFolder, cx))), write, self.cannot_add()))
            .child(div().w(px(190.)).child(self.fields.search.clone()))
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
                div().p(px(12.)).flex().flex_col().gap(px(20.)).children((0..8).map(|_| div().h(px(10.)).w(px(260.)).rounded(px(4.)).bg(t.press()))).into_any_element()
            }
        } else if n == 0 {
            if self.list.found.is_some() {
                empty(t, "No name matches", "The search looks at names in the whole vault, not inside files.")
            } else {
                empty(t, "This folder is empty", "Drop files here, or use Upload. They are encrypted on this computer before they are sent.")
            }.into_any_element()
        } else {
            let across = self.across(window);
            let grid = self.grid;
            uniform_list(if grid { "tiles" } else { "rows" }, n.div_ceil(across), cx.processor(move |this, range: Range<usize>, window, cx| {
                let n = this.list.rows.len();
                this.want(range.start * across..range.end * across, cx);
                range.map(|r| if grid {
                    div().h(px(TILE.1)).px(px(8.)).pt(px(8.)).flex().gap(px(8.))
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
        let head = |s: &str| div().text_color(t.text_2).text_size(px(12.)).child(s.to_string());
        div()
            .id("files")
            .role(Role::ListBox)
            .aria_label(if self.list.found.is_some() { "Search results" } else { "Files" })
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(Self::list_key))
            .when(self.can_add(), |d| d.drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(t.selected())))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, _, cx| this.dropped(dropped.0.to_vec(), cx)))
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .when(self.list.found.is_some() || !self.search_failed.is_empty(), |d| {
                let coverage = self.list.found.as_ref().map(|f| &f["coverage"]);
                let failed = !self.search_failed.is_empty();
                let words = if failed { format!("The search failed: {}", self.search_failed) } else {
                    format!("{} on this device. Clear the search to add files.", if n == 1 { "1 match".into() } else { format!("{n} matches") })
                };
                d.child(bar(t).child(div().id("matches").role(Role::Status).aria_label(words.clone()).flex_1().min_w(px(0.)).truncate().text_color(if failed { t.failure } else { t.text_2 }).child(words))
                    .when(coverage.is_some_and(|c| c["indexed"] != c["total"]), |d| d.child("Some items are not indexed yet"))
                    .when(failed, |d| d.child(button(t, "search-again", "Try again", Kind::Plain, true, cx.listener(|this, _, _, cx| { this.run_search(cx); cx.notify() }))))
                    .child(button(t, "clear", "Clear search", Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx)))))
            })
            .when(n > 0 && !self.grid, |d| d.child(
                columns().h(px(28.)).border_b_1().border_color(t.border)
                    .child(div().flex_1().flex().child(self.sorter(t, "by-name", "Name", By::Name, cx)))
                    .child(div().w(px(84.)).child(head("Evidence")))
                    .child(div().w(px(84.)).flex().justify_end().child(self.sorter(t, "by-size", "Size", By::Size, cx)))
                    .child(div().w(px(150.)).flex().justify_end().child(self.sorter(t, "by-time", "Modified", By::Time, cx)))))
            .child(div().flex_1().min_h(px(0.)).flex().flex_col().when(self.searching, |d| d.opacity(0.6)).child(body))
            .into_any_element()
    }

    /// What a screen reader says of an item: its worst state first.
    pub(super) fn spoken(&self, e: &Value, flags: &[Flag]) -> String {
        let name = text(e, "name");
        if is_folder(e) {
            return format!("Folder {name}{}", if e["saving"] == true { ", saving" } else { "" });
        }
        let f = self.list.facts.get(&key(e));
        let bytes = f.and_then(|f| f["size"].as_u64()).map(ui::size).unwrap_or_default();
        let at = f.and_then(|f| f["mtimeMs"].as_i64()).map(|m| ui::time(m / 1000)).unwrap_or_default();
        let worst = flags.iter().find(|f| f.mark == Mark::Failed).or(flags.iter().find(|f| f.mark == Mark::Pending));
        format!("{}. {name}, {bytes}, {at}", worst.map_or("Stored and committed".into(), |w| format!("{} {}", w.name, w.mark.word())))
    }

    pub(super) fn row(&self, t: Theme, i: usize, focused: bool, cx: &mut Context<Self>) -> El {
        let e = &self.list.rows[i];
        let f = self.list.facts.get(&key(e));
        let name = text(e, "name").to_string();
        let folder = is_folder(e);
        let flags = if folder { Vec::new() } else { self.evidence(e) };
        let bytes = f.and_then(|f| f["size"].as_u64()).map(ui::size).unwrap_or_default();
        let at = f.and_then(|f| f["mtimeMs"].as_i64()).map(|m| ui::time(m / 1000)).unwrap_or_default();
        let picture = self.picture_of(e, "thumbnail");
        let spoken = self.spoken(e, &flags);
        self.item(t, i, focused, spoken, cx)
            .flex().items_center().gap(px(12.)).px(px(16.)).flex_none()
            .h(px(32.))
            .w_full()
            .child(
                div().flex_1().min_w(px(0.)).flex().items_center().gap(px(8.))
                    // Names start on one line, whether a picture or an icon is before them.
                    .child(div().size(px(22.)).flex_none().flex().items_center().justify_center().child(match picture {
                        Some(p) => img(p).size(px(22.)).object_fit(gpui::ObjectFit::Cover).rounded(px(3.)).overflow_hidden().flex_none().into_any_element(),
                        None => icon(if folder { "folder" } else { "file" }, t.text).into_any_element(),
                    }))
                    .child(div().truncate().child(name))
                    .when(e["saving"] == true, |d| d.child(div().text_color(t.text_2).text_size(px(12.)).child("Saving")))
                    .when(self.list.found.is_some(), |d| {
                        let p = text(e, "path");
                        d.child(div().truncate().text_color(t.text_2).text_size(px(12.)).child(p.strip_suffix(text(e, "name")).unwrap_or(p).to_string()))
                    })
                    .when(e["similar"] == true, |d| d.child(div().px(px(5.)).rounded(px(4.)).border_1().border_color(t.pending).text_color(t.pending).text_size(px(11.)).child("similar names"))),
            )
            .child(div().w(px(84.)).child(ui::strip(t, &flags, false)))
            .child(div().w(px(84.)).flex().justify_end().text_color(t.text_2).child(bytes))
            .child(div().w(px(150.)).flex().justify_end().text_color(t.text_2).child(at))
            .into_any_element()
    }

    /// Opens the player of this computer on the verified video and says
    /// which form of it plays.
    pub(super) fn play(&mut self, path: &str, original: bool, cx: &mut Context<Self>) {
        let request = json!({"op": "play", "path": path, "original": original});
        self.ask(request, cx, |this, r, cx| match r {
            Ok(v) => {
                let bytes = ui::size(v["size"].as_u64().unwrap_or(0));
                this.say(
                    if v["playing"] == "copy" {
                        format!("Playing the streaming copy, {} by {}, {bytes}.", v["width"], v["height"])
                    } else {
                        format!("Playing the original, {bytes}.")
                    },
                    cx,
                );
                cx.open_url(text(&v, "url"));
            }
            Err(e) => this.fail(&e, cx),
        });
    }

    pub(super) fn side(&mut self, t: Theme, cx: &mut Context<Self>) -> El {
        let picked = self.list.picked();
        let one = (picked.len() == 1).then(|| picked[0].clone());
        let title = one.as_ref().map_or("Preview".to_string(), |e| text(e, "name").into());
        let marks = one.as_ref().filter(|e| !is_folder(e)).map(|e| self.evidence(e));
        let mut body = div().id("side").overflow_y_scroll().flex_1().p(px(12.)).flex().flex_col().gap(px(14.));
        match one.filter(|e| !is_folder(e)) {
            None => body = body.child(div().text_color(t.text_2).child(if picked.len() > 1 { format!("{} items selected.", picked.len()) } else { "Select a file to see it here.".into() })),
            Some(e) => {
                let video = e["media"] == "video-poster";
                let role = if video { "poster" } else { "preview" };
                if !e["media"].is_null() {
                    self.want_picture(&e, role, cx);
                }
                let picture = self.picture_of(&e, role);
                let flags = self.evidence(&e);
                let f = self.list.facts.get(&key(&e)).cloned().unwrap_or(Value::Null);
                let path = self.list.path_of(&e);
                let whole = path.clone();
                let entry = e.clone();
                body = body
                    .child(div().h(px(200.)).flex_none().rounded(px(6.)).bg(t.sunken).flex().items_center().justify_center().overflow_hidden().child(match picture {
                        Some(p) => img(p).size_full().object_fit(gpui::ObjectFit::Contain).into_any_element(),
                        None => div().p(px(16.)).text_color(t.text_2).child(if e["media"].is_null() { "This kind of file has no preview." } else { "Preview pending. The file itself is complete." }).into_any_element(),
                    }))
                    .child(row()
                        .when(video, |d| d.child(ui::unless(button(t, "play", "Play", Kind::Plain, self.online, cx.listener(move |this, _, _, cx| {
                            this.play(&path, false, cx);
                        })), self.online, AWAY)))
                        .when(video, |d| d.child(ui::unless(button(t, "play-original", "Play original", Kind::Plain, self.online, cx.listener(move |this, _, _, cx| {
                            this.play(&whole, true, cx);
                        })), self.online, AWAY)))
                        .child(ui::unless(button(t, "side-download", "Download", Kind::Plain, self.online, cx.listener(|this, _, _, cx| this.download(cx))), self.online, AWAY))
                        .child(button(t, "versions", "Versions", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.show_versions(&entry, cx)))))
                    .child(facts(t, vec![
                        ("Size", f["size"].as_u64().map(ui::size).unwrap_or_default()),
                        ("Modified", f["mtimeMs"].as_i64().map(|m| ui::when(m / 1000)).unwrap_or_default()),
                        ("Revision", e["revision"].to_string()),
                    ]))
                    .child(heading("Evidence", 13.))
                    .children(flags.iter().enumerate().map(|(i, f)| {
                        div().flex().gap(px(8.))
                            .child(div().pt(px(3.)).child(ui::glyph(t, i, f.mark, true, 13.)))
                            .child(div().flex_1().min_w(px(0.)).flex().flex_col()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(if f.mark == Mark::Filled { f.name.to_string() } else { format!("{}: {}", f.name, f.mark.word()) }))
                                .child(div().text_color(t.text_2).child(f.text.clone())))
                    }));
            }
        }
        div().id("panel").role(Role::Complementary).aria_label("Preview").w(px(340.)).flex_none().h_full().flex().flex_col().bg(t.surface).border_l_1().border_color(t.border)
            .child(bar(t).child(div().flex_1().truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                .when_some(marks, |d, m| d.child(ui::strip(t, &m, true)))
                .child(icon_button(t, "close-panel", "close", "Close the preview", cx.listener(|this, _, _, cx| { this.panel = false; cx.notify() }))))
            .child(body)
            .into_any_element()
    }

    /// How many items stand beside each other.
    pub(super) fn across(&self, window: &Window) -> usize {
        if !self.grid {
            return 1;
        }
        let side = if self.panel { 340. } else { 0. };
        let room = f32::from(window.viewport_size().width) - 240. - side - 16.;
        ((room / TILE.0) as usize).max(1)
    }

    /// What a row and a tile share: the role, the selection and the mouse.
    pub(super) fn item(&self, t: Theme, i: usize, focused: bool, spoken: String, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let e = &self.list.rows[i];
        let on = self.list.selected.contains(text(e, "id"));
        let entry = e.clone();
        div()
            .id(("row", i))
            .role(Role::ListBoxOption)
            .aria_label(spoken)
            .aria_selected(on)
            .aria_position_in_set(i + 1)
            .aria_size_of_set(self.list.rows.len())
            .border_1()
            .border_color(if focused && self.list.cursor == i { t.accent } else { gpui::transparent_black() })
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
        let folder = is_folder(e);
        let flags = if folder { Vec::new() } else { self.evidence(e) };
        let picture = self.picture_of(e, "thumbnail");
        let style = window.text_style();
        let name = shorten(text(e, "name"), TILE.0 - 24., |s| {
            let run = gpui::TextRun { len: s.len(), font: style.font(), color: t.text, background_color: None, underline: None, strikethrough: None };
            f32::from(window.text_system().shape_line(s.to_string().into(), px(13.), &[run], None).width())
        });
        let spoken = self.spoken(e, &flags);
        self.item(t, i, focused, spoken, cx)
            .w(px(TILE.0 - 8.)).h(px(TILE.1 - 8.)).p(px(7.)).rounded(px(6.)).flex().flex_col().gap(px(6.))
            .child(div().h(px(124.)).flex_none().rounded(px(4.)).bg(t.sunken).flex().items_center().justify_center().overflow_hidden().child(match picture {
                Some(p) => img(p).size_full().object_fit(gpui::ObjectFit::Contain).into_any_element(),
                None => gpui::svg().path(if folder { "folder" } else { "file" }).size(px(34.)).text_color(t.text_2).into_any_element(),
            }))
            .child(div().w_full().whitespace_nowrap().overflow_hidden().child(name))
            .child(div().h(px(12.)).when(!folder, |d| d.child(ui::strip(t, &flags, false))))
            .into_any_element()
    }

    /// A heading that sorts by its column.
    pub(super) fn sorter(&self, t: Theme, id: &'static str, label: &'static str, by: By, cx: &mut Context<Self>) -> El {
        let (now, down) = self.list.sort;
        let arrow = if now != by || self.list.found.is_some() { "" } else if down { " ↓" } else { " ↑" };
        div().id(id).role(Role::Button).aria_label(format!("Sort by {label}")).cursor_pointer().text_color(t.text_2).text_size(px(12.))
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
    fn a_long_name_keeps_its_end() {
        let wide = |s: &str| s.chars().count() as f32;
        assert_eq!(shorten("IMG_1532.jpg", 20., wide), "IMG_1532.jpg");
        assert_eq!(shorten("IMG_20260704_181500_1532.jpg", 20., wide), "IMG_202607…_1532.jpg");
        assert_eq!(shorten("abcdefghijklmnop", 5., wide), "…mnop");
    }
}
