//! Files that the server downloads from the web into the vault: the dialog
//! that asks for one, and their rows among the transfers.

use super::*;

const LEFT_OUT: [(&str, &str); 5] = [
    ("names", "with a name or a place that is not safe"),
    ("links", "that are links and not files"),
    ("encrypted", "with a password"),
    ("twice", "whose name is there twice"),
    ("packed", "packed in a way that the server cannot read"),
];

/// What the daemon says about them.
#[derive(Default)]
pub(super) struct Links {
    /// Whether the server can download at all.
    pub able: bool,
    /// It also unzips ZIP files of the vault.
    pub unzips: bool,
    pub list: Vec<Value>,
    /// The dialog that waits while its folder is being chosen.
    pub choosing: Option<Modal>,
    /// The dialog has another field now, which gets the keyboard.
    pub turned: bool,
}

/// It waits for the person.
fn is_stuck(f: &Value) -> bool {
    text(f, "state") == "failed" || f["stuck"] == true
}

fn part_of(f: &Value) -> f32 {
    match (f["bytes"].as_f64(), f["size"].as_f64()) {
        (Some(now), Some(all)) if all > 0. => (now / all).min(1.) as f32,
        _ => 0.,
    }
}

fn called(f: &Value) -> String {
    f["name"].as_str().unwrap_or("A download of the server").to_string()
}

fn state_words(f: &Value) -> String {
    if text(f, "state") == "failed" {
        return format!("Failed: {}", text(f, "reason"));
    }
    if let Some(why) = f["trouble"].as_str() {
        return why.to_string();
    }
    match text(f, "state") {
        "fetching" if f["stored"] == true => "The server unzips it",
        "fetching" => "The server downloads it",
        "fetched" => "Arrived, it is being saved",
        "saving" => "Another device is saving it",
        "lost" => "Interrupted, it starts again",
        _ => "Waiting for its turn on the server",
    }
    .into()
}

impl Links {
    pub fn stuck(&self) -> usize {
        self.list.iter().filter(|f| is_stuck(f)).count()
    }

    pub fn live(&self) -> Vec<&Value> {
        self.list.iter().filter(|f| !is_stuck(f)).collect()
    }

    /// The only one that moves, in words, and how far it is.
    pub fn one(f: &Value) -> (String, f32) {
        (called(f), part_of(f))
    }
}

impl Drive {
    /// What the daemon says now; true when something on screen changes.
    pub(super) fn got_links(&mut self, v: &Value, cx: &mut Context<Self>) -> bool {
        let list = v["fetches"].as_array().cloned().unwrap_or_default();
        let gone: Vec<Value> = self.links.list.iter().map(|f| f["id"].clone()).filter(|id| list.iter().all(|f| f["id"] != *id)).collect();
        for over in v["over"].as_array().into_iter().flatten() {
            if gone.contains(&over["id"]) && over["how"]["state"] == "saved" {
                self.say(format!("{} is in the vault.", text(&over["how"], "name")), cx);
            }
        }
        let able = v["able"] == true;
        let unzips = v["unzips"] == true;
        let changed = able != self.links.able || unzips != self.links.unzips || list != self.links.list;
        self.links.able = able;
        self.links.unzips = unzips;
        self.links.list = list;
        changed
    }

    pub(super) fn ask_link(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.upload_folder(cx) else { return };
        self.fields.link.update(cx, |f, cx| f.set("", None, cx));
        self.dialogs.show(Modal::Link { zip: None, found: None, folder, unzip: true });
        cx.notify();
    }

    /// Whether the server can unzip this file for the person.
    pub(super) fn can_unzip(&self, e: &Value) -> bool {
        self.links.unzips && self.online && self.can_write() && !is_folder(e) && text(e, "name").to_ascii_lowercase().ends_with(".zip")
    }

    pub(super) fn ask_unzip(&mut self, e: &Value, cx: &mut Context<Self>) {
        let zip = Some((text(e, "id").to_string(), text(e, "name").to_string()));
        self.dialogs.show(Modal::Link { zip, found: None, folder: e["parent"].as_str().unwrap_or(&self.list.folder).to_string(), unzip: true });
        cx.notify();
    }

    /// Whether the ZIP file of the dialog is unzipped.
    fn unzips(found: &Value, unzip: bool) -> bool {
        unzip && !found["zip"].is_null()
    }

    /// The main button: first a look at the link, then the start.
    pub(super) fn follow_link(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.dialogs.open() else { return };
        let Modal::Link { zip, found, folder, unzip } = &o.modal else { return };
        let stored = zip.is_some();
        let number = o.number;
        let Some(found) = found else {
            let url = self.fields.link.read(cx).text().trim().to_string();
            let request = match zip {
                Some((id, _)) => json!({"op": "unzip-look", "id": id}),
                None if url.is_empty() => return self.dialog_error("Paste a link first.", cx),
                None => json!({"op": "fetch-look", "url": url}),
            };
            self.dialogs.work(number);
            self.ask(request, cx, move |this, r, cx| match r {
                Ok(v) => this.link_found(number, v, cx),
                // Whoever closed the dialog no longer asks.
                Err(e) => _ = this.dialogs.fail(number, ui::sentence(&e)),
            });
            return cx.notify();
        };
        let name = self.fields.link_name.read(cx).text().trim().to_string();
        if name.is_empty() {
            return self.dialog_error("Give it a name.", cx);
        }
        let request = json!({"op": "fetch-start", "look": found["look"], "destId": folder, "name": name, "unzip": Self::unzips(found, *unzip)});
        self.dialogs.work(number);
        self.ask(request, cx, move |this, r, cx| match r {
            Ok(_) => {
                this.dialogs.close(number);
                this.say(format!("The server {} {name}. This computer can be off meanwhile.", if stored { "unzips" } else { "downloads" }), cx);
            }
            Err(e) if !this.dialogs.fail(number, ui::sentence(&e)) => this.fail(&e, cx),
            Err(_) => {}
        });
        cx.notify();
    }

    fn link_found(&mut self, number: u64, v: Value, cx: &mut Context<Self>) {
        // An answer for a dialog that is closed goes nowhere.
        if !self.dialogs.fail(number, String::new()) {
            return;
        }
        if let Some(dialogs::Open { modal: Modal::Link { found, unzip, .. }, .. }) = self.dialogs.open_mut() {
            *unzip = true;
            *found = Some(v);
        }
        self.name_link(cx);
        self.dialog_scroll = ScrollHandle::new();
        self.links.turned = true;
        cx.notify();
    }

    /// The name that the link offers, for the file or for the new folder.
    fn name_link(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Link { found: Some(found), unzip, .. }) = self.dialogs.open().map(|o| &o.modal) else { return };
        let name = if Self::unzips(found, *unzip) { text(&found["zip"], "name") } else { text(found, "name") }.to_string();
        self.fields.link_name.update(cx, |f, cx| f.set(&name, None, cx));
    }

    fn set_unzip(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(dialogs::Open { modal: Modal::Link { found: Some(found), unzip, .. }, .. }) = self.dialogs.open_mut() else { return };
        if *unzip == on {
            return;
        }
        let offered = |unzip: bool| if unzip { text(&found["zip"], "name") } else { text(found, "name") };
        // A name that the person typed stays.
        let own = self.fields.link_name.read(cx).text() != offered(*unzip);
        *unzip = on;
        if !own {
            self.name_link(cx);
        }
        cx.notify();
    }

    /// Puts the dialog aside for the columns of the folders.
    fn link_folder(&mut self, cx: &mut Context<Self>) {
        let Some(number) = self.dialogs.number() else { return };
        self.ask(Self::view_change("folders", json!({})), cx, move |this, r, cx| {
            let tree = match r {
                Ok(v) => Folders::new(v["folders"].as_array().cloned().unwrap_or_default()),
                Err(e) => return this.dialog_error(&ui::sentence(&e), cx),
            };
            let Some(modal) = this.dialogs.take(number) else { return };
            let Modal::Link { folder, .. } = &modal else { return };
            let mut way = vec![text(&this.vault, "root").to_string()];
            way.extend(tree.path(folder).into_iter().map(|x| x.1));
            this.fields.filter.update(cx, |f, cx| f.set("", None, cx));
            this.links.choosing = Some(modal);
            this.dialogs.show(Modal::Move { items: Vec::new(), from: None, tree, way, shown: None, job: None });
            this.chooser_scroll = ScrollHandle::new();
            this.chooser_scroll.scroll_to_item(99);
            cx.notify();
        });
    }

    /// The dialog comes back, with the folder that was chosen, if one was.
    pub(super) fn back_to_link(&mut self, to: Option<String>) {
        let Some(mut modal) = self.links.choosing.take() else { return };
        if let (Modal::Link { folder, .. }, Some(to)) = (&mut modal, to) {
            *folder = to;
        }
        self.dialogs.show(modal);
    }

    pub(super) fn link_dialog(&self, t: Theme, stored: Option<&str>, found: Option<&Value>, folder: &str, unzip: bool, cx: &mut Context<Self>) -> (String, Vec<El>, Vec<El>) {
        let busy = self.dialogs.open().is_some_and(|o| o.busy);
        let small = |s: String| div().text_size(em(12.)).text_color(t.dim).child(s).into_any_element();
        let ok = |label: &'static str, cx: &mut Context<Self>| button(t, "modal-ok", label, Kind::Primary, !busy, cx.listener(|this, _, _, cx| this.follow_link(cx))).into_any_element();
        let title = if stored.is_some() { "Unzip on the server" } else { "Download from a link" }.to_string();
        if let (Some(name), None) = (stored, found) {
            return (title, vec![
                div().child(format!("The server unzips {name} into a new folder, and encrypts each file. The ZIP file stays. This computer can be off meanwhile.")).into_any_element(),
                div().child("For that the server gets the key of this one file, and no other key. It forgets the key when it is done.").into_any_element(),
                small("Whoever controls the server can read this ZIP file and what is in it meanwhile, and could copy its key. A copied key goes on opening this version of this file, and nothing else.".into()),
            ], vec![
                button(t, "modal-cancel", "Cancel", Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx))).into_any_element(),
                ok(if busy { "Looking…" } else { "Let the server read it" }, cx),
            ]);
        }
        let Some(f) = found else {
            return (title, vec![
                self.field(t, "Link to a file", &self.fields.link),
                div().child("The server downloads the file and encrypts it as it comes. This computer can be off meanwhile.").into_any_element(),
                small("Whoever controls the server can see the link, and the file while it passes through. What is stored is encrypted, and the server keeps no key to it. The website sees the address of the server and not yours.".into()),
            ], vec![
                button(t, "modal-cancel", "Cancel", Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx))).into_any_element(),
                ok(if busy { "Looking…" } else { "Look at the link" }, cx),
            ]);
        };
        let mut body: Vec<El> = Vec::new();
        if f["page"] == true {
            body.push(trouble(t.pending, "This link leads to a web page and not to a file. The link behind the download button of the page may be the right one.").into_any_element());
        }
        let zip = &f["zip"];
        let unzips = Self::unzips(f, unzip);
        if !zip.is_null() {
            let holds = format!("{}, {}", ui::plural(zip["files"].as_u64().unwrap_or(0) as usize, "file"), ui::size(zip["size"].as_u64().unwrap_or(0)));
            body.push(div().flex().flex_col().gap(em(6.))
                .when(stored.is_none(), |d| d
                    .child(ui::choice(t, "unzip", "Unzip it", unzip, cx.listener(|this, _, _, cx| this.set_unzip(true, cx))))
                    .child(ui::choice(t, "keep-zip", "Keep the ZIP file", !unzip, cx.listener(|this, _, _, cx| this.set_unzip(false, cx)))))
                .child(small(if stored.is_some() { format!("{holds}, in a new folder. The ZIP file stays.") } else if unzip { format!("{holds}, in a new folder. The ZIP file itself is not kept.") } else { format!("It holds {holds} unzipped.") }))
                .into_any_element());
            let left: Vec<String> = LEFT_OUT.iter().filter_map(|(k, words)| zip["leftOut"][*k].as_u64().filter(|n| *n > 0).map(|n| format!("{n} {words}"))).collect();
            if unzip && !left.is_empty() {
                body.push(trouble(t.pending, format!("Left out: {}.", left.join(", "))).into_any_element());
            }
        }
        if let Some(why) = f["closed"].as_str() {
            body.push(trouble(t.pending, format!("This ZIP file cannot be unzipped on the way. {why}")).into_any_element());
        }
        body.push(self.field(t, if unzips { "Name of the new folder" } else { "Name" }, &self.fields.link_name));
        if stored.is_none() {
            body.push(facts(t, vec![("Website", text(f, "site").into()), ("Download", ui::size(f["size"].as_u64().unwrap_or(0)))]).into_any_element());
        }
        let place = self.folders.path(folder).last().map_or_else(|| self.title(), |x| x.0.clone());
        body.push(div().flex().items_center().gap(em(12.))
            .child(div().w(em(110.)).flex_none().text_color(t.dim).child("Save in"))
            .child(div().flex_1().min_w(em(0.)).truncate().child(place))
            .child(button(t, "link-folder", "Change", Kind::Plain, !busy, cx.listener(|this, _, _, cx| this.link_folder(cx))))
            .into_any_element());
        (title, body, vec![
            button(t, "modal-back", "Back", Kind::Plain, !busy, cx.listener(|this, _, _, cx| {
                if let Some(dialogs::Open { modal: Modal::Link { found, .. }, error, .. }) = this.dialogs.open_mut() {
                    *found = None;
                    error.clear();
                }
                this.links.turned = true;
                cx.notify();
            })).into_any_element(),
            ok(if busy { "Starting…" } else if stored.is_some() { "Unzip" } else if unzips { "Download and unzip" } else { "Download" }, cx),
        ])
    }

    fn on_link(&mut self, op: &'static str, id: Value, cx: &mut Context<Self>) {
        self.ask(json!({"op": op, "id": id}), cx, move |this, r, cx| match r {
            Ok(_) if op == "fetch-end" => {
                this.links.list.retain(|f| f["id"] != id);
                cx.notify();
            }
            Ok(_) => {}
            Err(e) => this.fail(&e, cx),
        });
    }

    pub(super) fn link_row(&self, t: Theme, n: usize, cx: &mut Context<Self>) -> El {
        let f = &self.links.list[n];
        let slim = self.page_width() < 640.;
        let (name, stuck) = (called(f), is_stuck(f));
        let color = if text(f, "state") == "failed" { Some(t.failure) } else if !f["trouble"].is_null() { Some(t.pending) } else { None };
        let mut note = state_words(f);
        if f["stored"] == true && color.is_none() {
            note += &format!(". {} from a ZIP file of the vault", ui::plural(f["files"].as_u64().unwrap_or(0) as usize, "file"));
        }
        if let Some(site) = f["site"].as_str().filter(|_| color.is_none()) {
            note += &format!(". From {site}");
            if f["unzip"] == true {
                note += &format!(", unzipped into {}", ui::plural(f["files"].as_u64().unwrap_or(0) as usize, "file"));
            }
        }
        let (now, all) = (f["bytes"].as_u64().unwrap_or(0), f["size"].as_u64().unwrap_or(0));
        let op = |op: &'static str, cx: &mut Context<Self>| -> Handler {
            let id = f["id"].clone();
            Box::new(cx.listener(move |this, _, _, cx| this.on_link(op, id.clone(), cx)))
        };
        line(t)
            .child(icon("link", t.text))
            .child(div().flex_1().min_w(em(0.)).flex().flex_col().child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                .child(map::spot(div().id(("link-note", n)), ("link-note", n), note.clone()).role(Role::Label).aria_label(note.clone()).text_size(em(12.)).child(said(t, color, note))))
            .when(!stuck && !slim, |d| d.child(ui::meter(t, part_of(f), None).w(em(150.)).flex_none()))
            .child(div().flex_none().when(!slim, |d| d.w(em(130.))).flex().justify_end().text_color(t.dim).child(if text(f, "state") == "fetching" { format!("{} of {}", ui::size(now), ui::size(all)) } else { ui::size(all) }))
            .child(div().flex_none().when(!slim, |d| d.min_w(em(150.))).flex().items_center().justify_end().gap(em(4.))
                // One whose record this device cannot read has no link.
                .when(stuck && (f["url"].is_string() || f["stored"] == true), |d| d.child(button(t, ("link-again", n), "Try again", Kind::Plain, true, op("fetch-again", cx))))
                .when(text(f, "state") != "saving", |d| d.child(icon_button(t, ("link-end", n), "close", format!("{} {name}", if stuck { "Dismiss" } else { "Cancel" }), op("fetch-end", cx)))))
            .into_any_element()
    }
}
