//! What the dialogs show and do.

use super::*;

const BUCKET: &str = "drive access add NAME --source s3://BUCKET/PREFIX --endpoint https://ENDPOINT --profile PROFILE";

impl Drive {
    pub(super) fn ask_name(&mut self, modal: Modal, cx: &mut Context<Self>) {
        let start = match &modal {
            Modal::Rename { name, .. } => name.clone(),
            _ => String::new(),
        };
        let stem = start.rfind('.').filter(|i| *i > 0).unwrap_or(start.len());
        self.fields.name.update(cx, |f, cx| f.set(&start, Some(0..stem), cx));
        self.dialogs.show(modal);
        cx.notify();
    }

    pub(super) fn show_versions(&mut self, e: &Value, cx: &mut Context<Self>) {
        let (id, name) = (text(e, "id").to_string(), text(e, "name").to_string());
        self.ask(Self::view_change("versions", json!({"id": id})), cx, move |this, r, cx| match r {
            Ok(v) => {
                let list = v["versions"].as_array().cloned().unwrap_or_default();
                this.dialogs.show(Modal::Versions { id, name, list });
            }
            Err(e) => this.fail(&e, cx),
        });
    }

    /// Asks where to, with the folders as they are now.
    pub(super) fn show_move(&mut self, cx: &mut Context<Self>) {
        let picked = self.list.picked();
        if picked.is_empty() {
            return;
        }
        let from = self.list.parent_of(&picked);
        let ids: Vec<String> = picked.iter().map(|e| text(e, "id").to_string()).collect();
        self.ask(Self::view_change("folders", json!({})), cx, move |this, r, cx| {
            let all = match r {
                Ok(v) => Folders::new(v["folders"].as_array().cloned().unwrap_or_default()),
                Err(e) => return this.fail(&e, cx),
            };
            let top = text(&this.vault, "root").to_string();
            let mut folders = vec![json!({"id": top, "depth": 0, "name": this.title()})];
            // A folder cannot go into itself or into what it holds.
            let mut inside = None;
            for (f, depth, _) in all.below(&top, |_| true) {
                if inside.is_some_and(|d| depth > d) {
                    continue;
                }
                inside = ids.iter().any(|i| i == text(f, "id")).then_some(depth);
                if inside.is_none() {
                    folders.push(json!({"id": f["id"], "depth": depth + 1, "name": f["name"]}));
                }
            }
            this.dialogs.show(Modal::Move { ids, from, folders });
        });
    }

    /// Checks a new name with what this computer knows, and then saves it.
    pub(super) fn confirm_name(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let name = self.fields.name.read(cx).text();
        let Some(open) = self.dialogs.open().filter(|o| !o.busy) else { return };
        let number = open.number;
        let (id, was) = match &open.modal {
            Modal::NewFolder => (String::new(), String::new()),
            Modal::Rename { id, name } => (id.clone(), name.clone()),
            _ => return,
        };
        if name.is_empty() {
            return;
        }
        if name == was {
            self.dialogs.close(number);
            return cx.notify();
        }
        let row = self.list.rows.iter().find(|e| text(e, "id") == id);
        let folder = row.and_then(|e| e["parent"].as_str()).unwrap_or(&self.list.folder).to_string();
        self.dialogs.work(number);
        self.ask(Self::view_change("preflight", json!({"id": folder, "names": [name]})), cx, move |this, r, cx| {
            // A dialog that was closed meanwhile changes nothing.
            if this.dialogs.number() != Some(number) {
                return;
            }
            let n = match r {
                Ok(v) => v["names"][0].clone(),
                Err(e) => {
                    this.dialogs.fail(number, ui::sentence(&e));
                    return;
                }
            };
            let there = &n["existing"];
            if n["state"] == "invalid" {
                this.dialogs.fail(number, format!("{}.", ui::sentence(text(&n, "reason"))));
            } else if !there.is_null() && text(there, "id") != id {
                this.dialogs.fail(number, format!("{} is in this folder already. Choose another name.", text(there, "name")));
            } else if id.is_empty() {
                this.dialogs.close(number);
                let id = drive_daemon::Id::random().hex();
                let request = Self::view_change("newFolder", json!({"id": folder, "name": name, "newId": id}));
                this.edit(Change::Add { folder, id, name }, request, String::new(), None, cx);
            } else {
                this.dialogs.close(number);
                let request = Self::view_change("renameItem", json!({"id": id, "name": name}));
                this.edit(Change::Rename { id, name }, request, String::new(), None, cx);
            }
        });
        cx.notify();
    }

    /// Keys of a dialog that is a list, or whose text is longer than the
    /// window.
    fn dialog_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        if key == "enter" {
            // On a button Enter is the button's.
            if self.dialog_focus.is_focused(window) {
                self.choose_row(cx);
            }
            return;
        }
        if let Some(on) = self.dialogs.step(key) {
            self.dialog_scroll.scroll_to_item(on);
        } else {
            let page = self.dialog_scroll.bounds().size.height;
            let by = match key {
                "down" => px(40.),
                "up" => px(-40.),
                "pagedown" => page * 0.9,
                "pageup" => page * -0.9,
                "end" => self.dialog_scroll.max_offset().y,
                "home" => -self.dialog_scroll.max_offset().y,
                _ => return,
            };
            let mut at = self.dialog_scroll.offset();
            at.y = (at.y - by).clamp(-self.dialog_scroll.max_offset().y, px(0.));
            self.dialog_scroll.set_offset(at);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Enter on the row of a dialog that is a list.
    fn choose_row(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.dialogs.open().filter(|o| !o.busy) else { return };
        match &o.modal {
            Modal::Move { ids, from, folders } => {
                let (ids, from, to) = (ids.clone(), from.clone(), text(&folders[o.on], "id").to_string());
                self.dialogs.close(o.number);
                self.move_to(ids, from, to, cx);
            }
            Modal::Versions { id, list, .. } => {
                let v = &list[o.on];
                if v["current"] != true && v["purged"] != true && self.can_write() {
                    let request = Self::view_change("restoreItemVersion", json!({"id": id, "version": v["version"]}));
                    self.change_in(request, format!("The version of revision {} is current again. The history is kept.", v["revision"]), cx);
                }
            }
            _ => {}
        }
    }

    pub(super) fn dialog(&self, t: Theme, window: &Window, cx: &mut Context<Self>) -> Option<El> {
        let open = self.dialogs.open()?;
        let (modal, on) = (&open.modal, open.on);
        let focused = self.dialog_focus.is_focused(window);
        let is_list = matches!(modal, Modal::Move { .. } | Modal::Versions { .. });
        let cancel = |label: &'static str, cx: &mut Context<Self>| button(t, "modal-cancel", label, Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx))).into_any_element();
        let p = |s: String| div().child(s).into_any_element();
        let dim = |s: &str| div().text_color(t.text_2).child(s.to_string()).into_any_element();
        let busy = open.busy;
        let (title, body, buttons): (String, Vec<El>, Vec<El>) = match modal {
            Modal::NewFolder | Modal::Rename { .. } => {
                let new = matches!(modal, Modal::NewFolder);
                (if new { "New folder" } else { "Rename" }.into(), vec![self.fields.name.clone().into_any_element()],
                 vec![cancel("Cancel", cx), button(t, "modal-ok", if new { "Create" } else { "Rename" }, Kind::Primary, !busy, cx.listener(|this, _, w, cx| this.confirm_name(w, cx))).into_any_element()])
            }
            Modal::Move { ids, folders, .. } => (
                format!("Move {}", ui::plural(ids.len(), "item")),
                folders.iter().enumerate().map(|(i, f)| {
                    option(t, ("to", i), format!("Move to {}", text(f, "name")), on == i, focused)
                        .h(px(28.)).px(px(8.)).cursor_pointer().hover(move |s| s.bg(t.hover()))
                        .pl(px(8. + 14. * f["depth"].as_f64().unwrap_or(0.) as f32))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(o) = this.dialogs.open_mut() { o.on = i }
                            this.choose_row(cx)
                        }))
                        .child(icon("folder", t.text)).child(div().min_w(px(0.)).truncate().child(text(f, "name").to_string()))
                        .into_any_element()
                }).collect(),
                vec![cancel("Cancel", cx)],
            ),
            Modal::Versions { name, list, .. } => (
                format!("Versions of {name}"),
                list.iter().enumerate().map(|(i, v)| {
                    let rev = v["revision"].as_u64().unwrap_or(0);
                    let (at, current) = (ui::when(v["at"].as_i64().unwrap_or(0)), v["current"] == true);
                    let more = format!("Revision {rev} from {}{}", text(v, "device"),
                        if v["purged"] == true { ", purged".into() } else { v["size"].as_u64().map(|n| format!(", {}", ui::size(n))).unwrap_or_default() });
                    option(t, ("version-row", i), format!("{at}. {more}{}", if current { ", current" } else { "" }), on == i, focused)
                        .min_h(px(48.)).px(px(8.)).py(px(5.))
                        .child(two(t, at, more))
                        .when(current, |d| d.child(div().font_weight(FontWeight::SEMIBOLD).child("Current")))
                        .when(!current && v["purged"] != true && self.can_write(), |d| d.child(button(t, ("version", i), "Make current", Kind::Plain, !busy, cx.listener(move |this, _, _, cx| {
                            if let Some(o) = this.dialogs.open_mut() { o.on = i }
                            this.choose_row(cx)
                        })).tab_stop(false)))
                        .into_any_element()
                }).collect(),
                vec![cancel("Close", cx)],
            ),
            Modal::Clashes { list, all, .. } => {
                let c = &list[0];
                let more = list.len() - 1;
                let all = *all;
                let pick = |id: &'static str, label: &'static str, how: &'static str, cx: &mut Context<Self>| button(t, id, label, Kind::Plain, true, cx.listener(move |this, _, _, cx| this.resolve_clash(how, cx))).into_any_element();
                let mut buttons = vec![cancel(if more > 0 { "Cancel the rest" } else { "Cancel" }, cx), pick("skip", "Skip", "skip", cx), pick("both", "Keep both", "keepBoth", cx)];
                if !c.folder {
                    buttons.push(pick("version", "Add as new version", "newVersion", cx));
                }
                (if c.same { "This name is taken" } else { "These names look alike" }.into(), vec![
                    facts(t, vec![("In the vault", c.existing.clone()), ("Incoming", c.path.display().to_string())]).into_any_element(),
                    dim(if c.same { "The names are the same." } else { "The names differ only in case or in how accents are written." }),
                    div().when(more > 0, |d| d.child(button(t, "all", format!("{} Do the same for {}", if all { "☑" } else { "☐" }, ui::plural(more, "more collision")), Kind::Quiet, true, cx.listener(|this, _, _, cx| {
                        if let Some(dialogs::Open { modal: Modal::Clashes { all, .. }, .. }) = this.dialogs.open_mut() { *all = !*all }
                        cx.notify();
                    })))).into_any_element(),
                ], buttons)
            }
            Modal::Purge { id, name } => {
                let id = id.clone();
                let done = format!("{name} was purged.");
                (format!("Purge {name}?"), vec![
                    p("This removes the item with everything in it and every version. It cannot be undone.".into()),
                    dim("The encrypted data is deleted later through a signed deletion plan. Independent backups keep their copies until their own retention ends."),
                ], vec![cancel("Keep it", cx), button(t, "modal-ok", if busy { "Purging" } else { "Purge for good" }, Kind::Danger, !busy, cx.listener(move |this, _, _, cx| {
                    this.change_in(Self::view_change("purgeItem", json!({"id": id})), done.clone(), cx)
                })).into_any_element()])
            }
            Modal::Approve { request, asks } => {
                let request = request.clone();
                ("Approve a new device".into(), vec![
                    p("Look at the new device and type or paste the code that it shows. Never use a code that someone sent you. If you did not start this yourself, reject the request.".into()),
                    self.field(t, "Code on the new device", &self.fields.code),
                    self.field(t, "Name for the device", &self.fields.label),
                    dim(&format!("It will be able to {asks}. It can never approve devices or purge files.")),
                ], vec![cancel("Cancel", cx), button(t, "modal-ok", if busy { "Approving" } else { "Approve" }, Kind::Primary, !busy, cx.listener(move |this, _, _, cx| {
                    let (code, label) = (this.fields.code.read(cx).text(), this.fields.label.read(cx).text().trim().to_string());
                    if label.is_empty() {
                        return this.dialog_error("Give the device a name.", cx);
                    }
                    let done = format!("{label} may now open this vault.");
                    this.change_in(json!({"op": "approve", "request": request, "code": code, "label": label}), done, cx)
                })).into_any_element()])
            }
            Modal::Revoke { device, label } => {
                let device = device.clone();
                let done = format!("{label} was removed.");
                (format!("Remove {label}?"), vec![
                    p("The service refuses the device from now on, and previews that it made are no longer shown.".into()),
                    dim("It keeps what it already downloaded. If it was stolen while unlocked, assume that its owner could read what the vault held until now."),
                ], vec![cancel("Keep it", cx), button(t, "modal-ok", if busy { "Removing" } else { "Remove" }, Kind::Danger, !busy, cx.listener(move |this, _, _, cx| {
                    this.change_in(json!({"op": "revoke", "device": device}), done.clone(), cx)
                })).into_any_element()])
            }
            Modal::AddAccess => ("Add a read path".into(), vec![
                self.field(t, "A folder with a copy of the storage", &self.fields.source),
                row().child(button(t, "choose-source", "Choose a folder", Kind::Plain, true, cx.listener(|this, _, _, cx| this.choose_source(cx)))).into_any_element(),
                dim("A bucket is added with a command, which reads its read-only key from your credential file:"),
                row().child(div().id("bucket-command").role(Role::Label).aria_label(BUCKET).flex_1().min_w(px(0.)).p(px(8.)).rounded(px(6.)).bg(t.sunken).font_family("JetBrains Mono").text_size(px(12.)).child(BUCKET))
                    .child(button(t, "copy-command", "Copy", Kind::Plain, true, cx.listener(|this, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(BUCKET.into()));
                        this.say("The command is copied.", cx);
                    }))).into_any_element(),
            ], vec![cancel("Cancel", cx), button(t, "modal-ok", if busy { "Adding" } else { "Add" }, Kind::Primary, !busy, cx.listener(|this, _, _, cx| this.add_source(cx))).into_any_element()]),
            Modal::Leave { to } => {
                let waiting = self.jobs.iter().filter(|j| !matches!(text(j, "state"), "complete" | "canceled" | "failed")).count();
                let (title, go, target) = match to {
                    None => ("Use a different server?".to_string(), "Set this vault aside", Value::Null),
                    Some(v) => (format!("Go back to {}?", setup::kept_words(v).0), "Switch", v["id"].clone()),
                };
                (title, vec![
                    p("This vault is locked and set aside on this computer with its keys. Nothing is deleted, here or on the server, and you can go back to it under Settings.".into()),
                    p(match waiting {
                        0 => "No transfer is running.".into(),
                        n => format!("{} here and go on when you come back.", if n == 1 { "1 transfer stops".into() } else { format!("{n} transfers stop") }),
                    }),
                    dim("To open this vault again you need its unlock passphrase, so make sure that you know it."),
                ], vec![cancel("Stay here", cx), button(t, "modal-ok", go, Kind::Primary, !busy, cx.listener(move |this, _, _, cx| this.switch(target.clone(), cx))).into_any_element()])
            }
            Modal::Note { title, lines } => (title.clone(), lines.iter().map(|l| p(l.clone())).collect(), vec![cancel("Close", cx)]),
        };
        let error = open.error.clone();
        // The title and the buttons stay; what is between them scrolls.
        let body = div().id("dialog-body").track_scroll(&self.dialog_scroll).min_h(px(0.)).overflow_y_scroll().flex().flex_col()
            .when(!is_list, |d| d.gap(px(12.)))
            .when(is_list, |d| d.role(Role::ListBox).aria_label(title.clone()))
            .children(body.into_iter().map(|b| div().flex_none().child(b)));
        Some(
            div().id("backdrop").occlude().absolute().inset_0().p(px(16.)).bg(gpui::black().opacity(0.4)).flex().items_center().justify_center()
                .child(
                    div().id("dialog").role(Role::Dialog).aria_label(title.clone()).track_focus(&self.dialog_focus).on_key_down(cx.listener(Self::dialog_key))
                        .occlude().w(px(500.)).max_w_full().max_h_full().p(px(20.)).flex().flex_col().gap(px(12.)).rounded(px(10.)).border_1().border_color(t.border).bg(t.surface).shadow_lg()
                        .child(div().flex_none().child(heading(&title, 15.)))
                        .child(body)
                        .when(!error.is_empty(), |d| d.child(div().id("modal-error").role(Role::Alert).aria_label(error.clone()).flex_none().text_color(t.failure).child(error.clone())))
                        .child(div().flex_none().flex().flex_wrap().justify_end().gap(px(8.)).children(buttons)),
                )
                .into_any_element(),
        )
    }

    pub(super) fn add_source(&mut self, cx: &mut Context<Self>) {
        let source = self.fields.source.read(cx).text().trim().to_string();
        if source.is_empty() {
            return self.dialog_error("Choose the folder first.", cx);
        }
        if source.starts_with("s3://") {
            return self.dialog_error("This is a bucket. Add it with the command above.", cx);
        }
        self.change_in(json!({"op": "access-add", "name": source, "source": source}), "Added. Check it now to use it as evidence.", cx)
    }

    fn choose_source(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Use this folder".into()) });
        let number = self.dialogs.number();
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(p))) if this.dialogs.number() == number => {
                    this.fields.source.update(cx, |f, cx| f.set(&p[0].display().to_string(), None, cx));
                }
                Ok(Err(e)) => this.dialog_error(&format!("The file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn dialog_error(&mut self, why: &str, cx: &mut Context<Self>) {
        if let Some(number) = self.dialogs.number() {
            self.dialogs.fail(number, why.into());
        }
        cx.notify();
    }
}
