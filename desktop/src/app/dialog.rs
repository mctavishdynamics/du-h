//! What the dialogs show and do.

use super::*;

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
        self.show_folders(ids, from, None, cx);
    }

    /// Asks for another folder for an upload whose folder is gone.
    pub(super) fn show_place(&mut self, job: i64, name: String, cx: &mut Context<Self>) {
        self.show_folders(Vec::new(), None, Some((job, name)), cx);
    }

    fn show_folders(&mut self, ids: Vec<String>, from: Option<String>, job: Option<(i64, String)>, cx: &mut Context<Self>) {
        self.ask(Self::view_change("folders", json!({})), cx, move |this, r, cx| {
            let all = match r {
                Ok(v) => Folders::new(v["folders"].as_array().cloned().unwrap_or_default()),
                Err(e) => return this.fail(&e, cx),
            };
            let top = text(&this.vault, "root").to_string();
            let mut folders = vec![json!({"id": top, "depth": 0, "name": this.title(), "path": "/"})];
            let mut above: Vec<String> = Vec::new();
            // A folder cannot go into itself or into what it holds.
            let mut inside = None;
            for (f, depth, _) in all.below(&top, |_| true) {
                if inside.is_some_and(|d| depth > d) {
                    continue;
                }
                inside = ids.iter().any(|i| i == text(f, "id")).then_some(depth);
                if inside.is_none() {
                    above.truncate(depth);
                    folders.push(json!({"id": f["id"], "depth": depth + 1, "name": f["name"], "in": above.join(" / "), "path": format!("/{}{}{}", above.join("/"), if above.is_empty() { "" } else { "/" }, text(f, "name"))}));
                    above.push(text(f, "name").to_string());
                }
            }
            let shown = (0..folders.len()).collect();
            this.fields.filter.update(cx, |f, cx| f.set("", None, cx));
            this.dialogs.show(Modal::Move { ids, from, folders, shown, job });
        });
    }

    /// The folders whose name holds what the filter says.
    pub(super) fn filter_folders(&mut self, cx: &mut Context<Self>) {
        let want = self.fields.filter.read(cx).text().trim().to_lowercase();
        let Some(o) = self.dialogs.open_mut() else { return };
        let Modal::Move { folders, shown, .. } = &mut o.modal else { return };
        let was = shown.get(o.on).copied();
        *shown = (0..folders.len()).filter(|i| text(&folders[*i], "name").to_lowercase().contains(&want)).collect();
        // The chosen folder stays chosen while it shows.
        o.on = was.and_then(|w| shown.iter().position(|i| *i == w)).unwrap_or(0);
        cx.notify();
    }

    /// Where the open dialog would move the items: the folder and whether
    /// they can go there.
    fn chosen_folder(&self) -> Option<(&Value, bool)> {
        let o = self.dialogs.open()?;
        let Modal::Move { from, folders, shown, .. } = &o.modal else { return None };
        let f = &folders[*shown.get(o.on)?];
        Some((f, from.as_deref() != Some(text(f, "id"))))
    }

    fn move_chosen(&mut self, cx: &mut Context<Self>) {
        let Some((folder, true)) = self.chosen_folder() else { return };
        let to = text(folder, "id").to_string();
        let path = text(folder, "path").to_string();
        let Some(o) = self.dialogs.open() else { return };
        let Modal::Move { ids, from, job, .. } = &o.modal else { return };
        if let Some((job, _)) = job {
            let request = json!({"op": "redirect", "job": job, "to": path});
            return self.change_in(request, "The upload goes on there.", cx);
        }
        let (ids, from, number) = (ids.clone(), from.clone(), o.number);
        self.dialogs.close(number);
        self.move_to(ids, from, to, cx);
    }

    // -- the fields of a dialog -------------------------------------------------------

    /// The fields of the open dialog in their order, and whether each has
    /// to say something.
    pub(super) fn dialog_fields(&self, cx: &App) -> Vec<(Entity<TextInput>, bool)> {
        let f = &self.fields;
        let list: Vec<(&Entity<TextInput>, bool)> = match self.dialogs.open().map(|o| &o.modal) {
            Some(Modal::NewFolder | Modal::Rename { .. }) => vec![(&f.name, true)],
            Some(Modal::Move { .. }) => vec![(&f.filter, false)],
            Some(Modal::Approve { known: Some(_), .. }) => vec![(&f.code, true)],
            Some(Modal::Approve { .. }) => vec![(&f.code, true), (&f.label, true)],
            Some(Modal::Own(super::account::Own::Storage { .. })) => self.own_fields(cx),
            Some(Modal::AddAccess) if self.is_bucket(cx) => {
                vec![(&f.source, true), (&f.endpoint, true), (&f.region, false), (&f.access, true), (&f.secret, true)]
            }
            Some(Modal::AddAccess) => vec![(&f.source, true)],
            Some(Modal::AddSync) => vec![(&f.source, true), (&f.sync_to, true)],
            Some(Modal::Passphrase) => vec![(&f.present, true), (&f.fresh, true), (&f.repeat, true)],
            Some(Modal::VersionLimit { keep, shown: None }) if keep != "all" => vec![(&f.limit, true)],
            Some(Modal::WorkerLimits { .. }) => vec![(&f.work_cores, false), (&f.work_memory, false), (&f.work_disk, false), (&f.work_hours, false)],
            Some(Modal::Limits) => vec![(&f.send, false), (&f.receive, false), (&f.parts, false)],
            // A passphrase for the kit is a choice, but then it is repeated.
            Some(Modal::NewKit) => vec![(&f.fresh, false), (&f.repeat, !f.fresh.read(cx).text().is_empty())],
            Some(Modal::KitPass { .. }) => vec![(&f.kit, true)],
            Some(Modal::Decide { .. }) => vec![(&f.confirm, true)],
            Some(Modal::LostEnd) => vec![(&f.end, true)],
            Some(Modal::NewShare { pass, .. }) => [Some((&f.name, true)), pass.then_some((&f.present, true))].into_iter().flatten().collect(),
            Some(Modal::JoinShare { pass, .. }) => [Some((&f.invite, true)), Some((&f.device, true)), pass.then_some((&f.present, true))].into_iter().flatten().collect(),
            Some(Modal::Invite { .. }) => vec![(&f.name, true)],
            _ => Vec::new(),
        };
        list.into_iter().map(|(f, needed)| (f.clone(), needed)).collect()
    }

    /// Enter in a field of a dialog: on to one that still needs something,
    /// or the main button when none does.
    pub(super) fn enter(&mut self, at: &Entity<TextInput>, window: &mut Window, cx: &mut Context<Self>) {
        let list = self.dialog_fields(cx);
        let Some(i) = list.iter().position(|(f, _)| f == at) else { return };
        let empty = |(f, needed): &&(Entity<TextInput>, bool)| *needed && f.read(cx).text().trim().is_empty();
        if empty(&&list[i]) {
            return;
        }
        match list[i..].iter().chain(&list[..i]).find(empty) {
            Some((f, _)) => {
                let to = f.read(cx).focus_handle_of();
                window.focus(&to, cx);
            }
            None => self.finish_dialog(window, cx),
        }
    }

    /// Enter in a form outside a dialog: on to the next empty field, or to
    /// the last one.
    pub(super) fn next_field(&mut self, after: &[&Entity<TextInput>], window: &mut Window, cx: &mut Context<Self>) {
        let Some(to) = after.iter().find(|f| f.read(cx).text().is_empty()).or(after.last()).copied() else { return };
        let to = to.read(cx).focus_handle_of();
        window.focus(&to, cx);
    }

    /// The main button of the open dialog. One that deletes or gives
    /// something up is not here: it waits for its own button.
    pub(super) fn finish_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(o) = self.dialogs.open().filter(|o| !o.busy) else { return };
        match &o.modal {
            Modal::NewFolder | Modal::Rename { .. } => self.confirm_name(window, cx),
            Modal::Move { .. } => self.move_chosen(cx),
            Modal::Approve { .. } => self.approve(cx),
            Modal::Own(_) => self.finish_own(cx),
            Modal::AddAccess => self.add_source(cx),
            Modal::AddSync => self.add_sync(cx),
            Modal::Passphrase => self.change_passphrase(window, cx),
            Modal::Limits => self.set_limits(cx),
            Modal::WorkerLimits { .. } => self.set_worker_limits(cx),
            Modal::VersionLimit { .. } => self.look_at_limit(cx),
            Modal::Place { .. } => self.set_routing(cx),
            Modal::NewKit => self.make_kit(window, cx),
            Modal::KitPass { .. } => self.kit_with_passphrase(cx),
            Modal::NewShare { .. } => self.make_share(cx),
            Modal::JoinShare { .. } => self.join_share(None, cx),
            Modal::Invite { .. } => self.invite(cx),
            _ => {}
        }
    }

    /// Says at a field why it cannot be used, and puts the keyboard there.
    pub(super) fn refuse(&mut self, f: &Entity<TextInput>, why: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        f.update(cx, |f, cx| f.refuse(why, cx));
        let to = f.read(cx).focus_handle_of();
        window.focus(&to, cx);
        cx.notify();
    }

    fn change_passphrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let [old, new, again] = [&self.fields.present, &self.fields.fresh, &self.fields.repeat].map(|f| (f.clone(), f.read(cx).text()));
        if old.1.is_empty() {
            return self.refuse(&old.0, "Type the present passphrase.", window, cx);
        }
        if new.1.chars().count() < 10 {
            return self.refuse(&new.0, "Use at least 10 characters.", window, cx);
        }
        if new.1 != again.1 {
            return self.refuse(&again.0, "The two passphrases differ.", window, cx);
        }
        let Some(number) = self.dialogs.number() else { return };
        self.dialogs.work(number);
        self.ask(json!({"op": "change-passphrase", "passphrase": old.1, "newPassphrase": new.1}), cx, move |this, r, cx| match r {
            Ok(v) => {
                this.dialogs.close(number);
                match v["keyringProblem"].as_str() {
                    Some(why) => this.fail(&format!("The passphrase is changed. The keyring no longer unlocks this computer: {why}"), cx),
                    None => this.say("The new passphrase unlocks this computer from now on.", cx),
                }
            }
            Err(e) if e.contains("does not open the keystore") => {
                this.dialogs.fail(number, String::new());
                this.fields.present.update(cx, |f, cx| f.refuse("This is not the present passphrase.", cx));
            }
            Err(e) if !this.dialogs.fail(number, ui::sentence(&e)) => this.fail(&e, cx),
            Err(_) => {}
        });
        cx.notify();
    }

    fn approve(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Approve { request, asks, known, owner, person }) = self.dialogs.open().map(|o| &o.modal) else { return };
        let owns = *owner == Some(true);
        if known.is_some() && !owns {
            return self.dialog_error("Confirm the full access, or reject the request.", cx);
        }
        let code = self.fields.code.read(cx).text();
        let label = known.clone().unwrap_or_else(|| self.fields.label.read(cx).text().trim().to_string());
        if code.trim().is_empty() {
            return self.dialog_error("Type the code that the device shows.", cx);
        }
        if label.is_empty() {
            return self.dialog_error("Give the device a name.", cx);
        }
        // An owner device can do everything; another one what it asked for.
        // The role of a person comes from the signed invitation.
        let bits: u64 = if person.is_some() { 0 } else { asks.iter().map(|a| match a.as_str() { "read" => 1, "contribute" => 2, "manage" if owns => 4, "derive" => 8, "verify" => 16, _ => 0 }).sum() };
        let request = json!({"op": "approve", "request": request, "code": code, "label": label, "capabilities": bits});
        let done = if let Some((name, _)) = person { format!("{name} may now open this folder with {label}.") } else if owns { format!("{label} has full access now.") } else { format!("{label} may now open this vault.") };
        self.change_in(request, done, cx)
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
                "down" => px(40. * self.scale),
                "up" => px(-40. * self.scale),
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

    /// Enter on a dialog that is a list.
    fn choose_row(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.dialogs.open().filter(|o| !o.busy) else { return };
        match &o.modal {
            Modal::Move { .. } => self.move_chosen(cx),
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
        let mut head: Vec<El> = Vec::new();
        let ok = |label: &str, cx: &mut Context<Self>| button(t, "modal-ok", label.to_string(), Kind::Primary, !busy, cx.listener(|this, _, w, cx| this.finish_dialog(w, cx))).into_any_element();
        let copies = |id: &'static str, label: &'static str, what: String, said: &'static str, cx: &mut Context<Self>| button(t, id, label, Kind::Plain, true, cx.listener(move |this, _, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(what.clone()));
            this.say(said, cx);
        })).into_any_element();
        let (title, body, buttons): (String, Vec<El>, Vec<El>) = match modal {
            Modal::NewFolder | Modal::Rename { .. } => {
                let new = matches!(modal, Modal::NewFolder);
                (if new { "New folder" } else { "Rename" }.into(), vec![self.fields.name.clone().into_any_element()],
                 vec![cancel("Cancel", cx), ok(if new { "Create" } else { "Rename" }, cx)])
            }
            Modal::Move { ids, from, folders, shown, job } => {
                let filtered = !self.fields.filter.read(cx).text().trim().is_empty();
                let mut rows: Vec<El> = shown.iter().enumerate().map(|(i, at)| {
                    let f = &folders[*at];
                    let here = from.as_deref() == Some(text(f, "id"));
                    let name = text(f, "name").to_string();
                    option(t, ("to", i), if here { format!("{name}, they are here now") } else { name.clone() }, on == i, true)
                        .h(em(28.)).px(em(8.)).cursor_pointer().hover(move |s| s.bg(t.hover()))
                        .when(!filtered, |d| d.pl(em(8. + 14. * f["depth"].as_f64().unwrap_or(0.) as f32)))
                        .on_click(cx.listener(move |this, _, w, cx| {
                            if let Some(o) = this.dialogs.open_mut() { o.on = i }
                            // What is typed next still filters.
                            let to = this.fields.filter.read(cx).focus_handle_of();
                            w.focus(&to, cx);
                            cx.notify();
                        }))
                        .child(icon("folder", if here { t.text_2 } else { t.text })).child(div().min_w(em(0.)).truncate().when(here, |d| d.text_color(t.text_2)).child(name))
                        .when(here, |d| d.child(div().flex_none().text_size(em(12.)).text_color(t.text_2).child("here now")))
                        .when(filtered, |d| d.child(div().min_w(em(0.)).truncate().text_size(em(12.)).text_color(t.text_2).child(text(f, "in").to_string())))
                        .into_any_element()
                }).collect();
                if rows.is_empty() {
                    rows.push(dim("No folder has this name."));
                }
                let (name, may) = self.chosen_folder().map_or((String::new(), false), |(f, may)| (text(f, "name").to_string(), may));
                let words: SharedString = if job.is_some() { "Upload here".into() } else if name.is_empty() { "Move".into() } else { format!("Move to {name}").into() };
                head.push(self.fields.filter.clone().into_any_element());
                (match job { Some((_, name)) => format!("Where to put {name}?"), None => format!("Move {}", ui::plural(ids.len(), "item")) }, rows, vec![cancel("Cancel", cx),
                    ui::unless(ui::frame(t, "modal-ok", words.clone(), Kind::Primary, may, cx.listener(|this, _, w, cx| this.finish_dialog(w, cx))), may, "They are in this folder already.")
                        .child(div().max_w(em(280.)).truncate().child(words)).into_any_element()])
            }
            Modal::Versions { id, name, list } => (
                format!("Versions of {name}"),
                list.iter().enumerate().map(|(i, v)| {
                    let rev = v["revision"].as_u64().unwrap_or(0);
                    let (at, current) = (ui::when(v["at"].as_i64().unwrap_or(0)), v["current"] == true);
                    // An imported version has the time that it had in the old vault.
                    let first = &v["imported"];
                    let at = first["at"].as_i64().map_or(at, ui::when);
                    let from = if first.is_null() { format!("Revision {rev}") } else { format!("Imported, revision {} there and {rev} here,", first["revision"]) };
                    let more = format!("{from} from {}{}", text(v, "device"),
                        if v["purged"] == true { ", deleted for good".into() } else { v["size"].as_u64().map(|n| format!(", {}", ui::size(n))).unwrap_or_default() });
                    option(t, ("version-row", i), format!("{at}. {more}{}", if current { ", current" } else { "" }), on == i, focused)
                        .min_h(em(48.)).px(em(8.)).py(em(5.))
                        .child(two(t, at, more))
                        .when(current, |d| d.child(div().font_weight(FontWeight::SEMIBOLD).child("Current")))
                        .when(v["purged"] != true && self.online, |d| {
                            let what = json!({"id": id, "version": v["version"]});
                            d.child(icon_button(t, ("version-get", i), "download", format!("Download the version of revision {rev}"), cx.listener(move |this, _, _, cx| this.download_these(vec![what.clone()], cx))).tab_stop(false))
                        })
                        .when(!current && v["purged"] != true && self.owner() && self.online, |d| {
                            let size = v["size"].as_u64().map(ui::size).unwrap_or_default();
                            let (request, title, about, done) = (
                                Self::view_change("purgeItem", json!({"id": id, "version": v["version"]})),
                                format!("Delete revision {rev} of {name} for good?"),
                                format!("Only this old version goes, which has {size}. The current one and the others stay."),
                                format!("The version of revision {rev} is deleted for good."),
                            );
                            d.child(icon_button(t, ("version-purge", i), "trash", format!("Delete the version of revision {rev} for good"), cx.listener(move |this, _, _, cx| {
                                this.dialogs.dismiss();
                                this.dialogs.show(Modal::Purge { request: request.clone(), title: title.clone(), about: about.clone(), done: done.clone() });
                                cx.notify();
                            })).tab_stop(false))
                        })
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
                    buttons.push(pick("version", "Add as new version", "version", cx));
                }
                (if c.same { "This name is taken" } else { "These names look alike" }.into(), vec![
                    facts(t, {
                        let one = |name: String, more: &str| if more.is_empty() { name } else { format!("{name}, {more}") };
                        let name = c.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        vec![("In the vault", one(c.existing.clone(), if c.folder { "a folder" } else { &c.facts[0] })), ("Incoming", one(name, &c.facts[1])), ("From", c.path.parent().map(|p| p.display().to_string()).unwrap_or_default())]
                    }).into_any_element(),
                    div().when(!c.same, |d| d.child(dim("The names differ only in case or in how accents are written. Some systems cannot keep both in one folder."))).into_any_element(),
                    div().when(more > 0, |d| d.child(ui::check(t, "all", format!("Do the same for {}", ui::plural(more, "more collision")), all, cx.listener(|this, _, _, cx| {
                        if let Some(dialogs::Open { modal: Modal::Clashes { all, .. }, .. }) = this.dialogs.open_mut() { *all = !*all }
                        cx.notify();
                    })))).into_any_element(),
                ], buttons)
            }
            Modal::Purge { request, title, about, done } => {
                let (request, done) = (request.clone(), done.clone());
                (title.clone(), vec![
                    p(about.clone()),
                    dim("It cannot be undone. The storage is freed later, after a waiting period. Copies that someone already downloaded stay."),
                ], vec![cancel("Keep", cx), button(t, "modal-ok", if busy { "Deleting…" } else { "Delete for good" }, Kind::Danger, !busy, cx.listener(move |this, _, _, cx| {
                    this.change_in(request.clone(), done.clone(), cx)
                })).into_any_element()])
            }
            Modal::Cleanup(what) => {
                let gone = what["expiring"].as_array().cloned().unwrap_or_default();
                let mut body = Vec::new();
                if !gone.is_empty() {
                    body.push(p(format!("{} past 30 days in the trash {} for good now:", ui::plural(gone.len(), "item"), if gone.len() == 1 { "goes" } else { "go" })));
                    body.extend(gone.iter().take(8).map(|x| dim(&format!("{}, {}", text(x, "path"), ui::size(x["bytes"].as_u64().unwrap_or(0))))));
                    if gone.len() > 8 {
                        body.push(dim(&format!("and {} more", gone.len() - 8)));
                    }
                }
                let old = what["versions"].as_u64().unwrap_or(0) as usize;
                if old > 0 {
                    body.push(p(format!("{} beyond your rule {} for good now too.", ui::plural(old, "earlier version"), if old == 1 { "goes" } else { "go" })));
                }
                if what["limitWaits"] == true {
                    body.push(p("The rule for earlier versions waits for you and takes nothing yet. It is under Settings.".into()));
                }
                body.push(p(format!("The service deletes {} that only deleted files use, at every place, after a waiting period. Until it ends you can cancel the plan here. Files that you still have are not touched.", ui::plural(what["objects"].as_u64().unwrap_or(0) as usize, "stored part"))));
                let title = format!("Free {}?", ui::size(what["bytes"].as_u64().unwrap_or(0)));
                (title, body, vec![cancel("Not now", cx), button(t, "modal-ok", if busy { "Planning…" } else { "Clean up" }, Kind::Danger, !busy, cx.listener(|this, _, _, cx| {
                    this.change_in(json!({"op": "gc-plan", "expireTrash": true}), "Planned. The storage is freed after the waiting period.", cx)
                })).into_any_element()])
            }
            Modal::Taken { ids, from, to, taken } => {
                let (rest, all) = (ids.iter().filter(|i| !taken.iter().any(|t| t.0 == **i)).cloned().collect::<Vec<_>>(), ids.clone());
                let both: Vec<String> = taken.iter().map(|x| x.0.clone()).collect();
                let (from2, to2, from, to) = (from.clone(), to.clone(), from.clone(), to.clone());
                let mut body: Vec<El> = taken.iter().take(8).map(|x| p(x.1.clone())).collect();
                if taken.len() > 8 {
                    body.push(dim(&format!("and {} more", taken.len() - 8)));
                }
                body.push(dim("Keep both puts a number behind the name of what you move. Nothing is replaced."));
                let mut buttons = vec![cancel("Cancel", cx)];
                if !rest.is_empty() {
                    buttons.push(button(t, "skip", "Move the others", Kind::Plain, true, cx.listener(move |this, _, _, cx| {
                        this.dialogs.dismiss();
                        this.move_now(rest.clone(), from2.clone(), to2.clone(), Vec::new(), cx);
                    })).into_any_element());
                }
                buttons.push(button(t, "both", "Keep both", Kind::Primary, true, cx.listener(move |this, _, _, cx| {
                    this.dialogs.dismiss();
                    this.move_now(all.clone(), from.clone(), to.clone(), both.clone(), cx);
                })).into_any_element());
                (if taken.len() == 1 { "The folder has this name already".into() } else { format!("The folder has {} of these names already", taken.len()) }, body, buttons)
            }
            Modal::Back { ids, name, with, gone: true } => {
                let (ids, name2, mut with) = (ids.clone(), name.clone(), with.clone());
                with["folder"] = self.vault["root"].clone();
                let (what, them) = if ids.len() == 1 { ("The folder that held it is no longer in the vault.", "it") } else { ("A folder that held one of them is no longer in the vault.", "all of them") };
                (format!("{name} cannot go back where it was"), vec![
                    p(format!("{what} You can restore {them} to the top of the vault and move {them} from there.")),
                ], vec![cancel("Leave it in the trash", cx), button(t, "modal-ok", "Restore to the top of the vault", Kind::Primary, !busy, cx.listener(move |this, _, _, cx| {
                    this.dialogs.dismiss();
                    this.restore(ids.clone(), name2.clone(), with.clone(), cx)
                })).into_any_element()])
            }
            Modal::Prove { kit, ring, .. } => ("Open the kit that you saved".into(), vec![
                p(format!("The vault is made, and its recovery kit is at {}. Open that file now. This restores a test file with the kit alone, and proves that the copy is good.", kit.display())),
                dim("Without the kit and without an enrolled device nobody can restore the files, not the operator and not support."),
            ].into_iter().chain(ring.as_deref().map(dim)).collect(), vec![
                cancel("Later", cx), button(t, "modal-ok", if busy { "Restoring a test file…" } else { "Open the kit" }, Kind::Primary, !busy, cx.listener(|this, _, _, cx| this.prove_kit(cx))).into_any_element()]),
            Modal::Back { ids, name, with, .. } => {
                let mut with = with.clone();
                with["keepBoth"] = json!(true);
                if let [id] = &ids[..] { with["id"] = json!(id) } else { with["ids"] = json!(ids) }
                (format!("There is another {name} now"), vec![
                    p("It is where this one would go. Restored beside it, this one gets a number behind its name. Neither is replaced.".into()),
                ], vec![cancel("Leave it in the trash", cx), button(t, "modal-ok", if busy { "Restoring…" } else { "Restore beside it" }, Kind::Primary, !busy, cx.listener(move |this, _, _, cx| {
                    this.change_in(Self::view_change("untrashItem", with.clone()), "It is back, with a number behind its name.", cx)
                })).into_any_element()])
            }
            Modal::Approve { asks, known, owner, person, .. } => {
                let warning = p("Look at that device and type or paste the code that it shows. Never use a code that someone sent you. If you did not start this yourself, reject the request.".into());
                let mut body = match known {
                    Some(label) => vec![
                        p(format!("{label} is in this vault already and asks for full access.")), warning,
                        self.field(t, "Code on that device", &self.fields.code),
                    ],
                    None => vec![warning,
                        self.field(t, "Code on the new device", &self.fields.code),
                        self.field(t, "Name for the device", &self.fields.label),
                    ],
                };
                if let (Some(on), None) = (*owner, known) {
                    body.push(ui::check(t, "approve-owner", "Full access", on, cx.listener(move |this, _, _, cx| {
                        if let Some(dialogs::Open { modal: Modal::Approve { owner, .. }, error, .. }) = this.dialogs.open_mut() {
                            *owner = Some(!on);
                            error.clear();
                        }
                        cx.notify();
                    })).into_any_element());
                }
                if let Some((name, _)) = person {
                    body[0] = p(format!("Ask {name}, on the phone or face to face, for the code that their device shows, and type it. Never take the code from a message: somebody else could have sent it. If you did not invite {name}, reject the request."));
                }
                body.push(if let Some((name, role)) = person {
                    dim(&format!("{name}: {}. The invitation fixed this.", shares::role_of(role)))
                } else if known.is_some() {
                    dim("It can then also add and remove devices, this one too, and delete files for good.")
                } else if *owner == Some(true) {
                    dim("It can also add and remove devices, this one too, and delete files for good. Turn this off for a device that is not yours alone.")
                } else {
                    dim(&format!("It will be able to {}. It cannot add or remove devices or delete files for good.", devices::can(asks)))
                });
                (known.as_ref().map_or_else(|| "Approve a new device".to_string(), |label| format!("Full access for {label}")), body, vec![cancel("Cancel", cx), ok(if busy { "Approving…" } else { "Approve" }, cx)])
            }
            Modal::AskOwner { code, expires, .. } => ("Full access for this computer".into(), vec![
                p("On a device with full access, open Devices and enter this code there.".into()),
                div().id("owner-code").role(Role::Label).aria_label(code.clone()).py(em(14.)).rounded(em(6.)).bg(t.sunken).flex().justify_center()
                    .font_family("JetBrains Mono").text_size(em(18.)).child(code.clone()).into_any_element(),
                dim(&format!("The code proves that the service did not put another key in between, so copy it only from this screen. Waiting for the approval; the request ends {}.", ui::when(*expires))),
            ], vec![cancel("Stop waiting", cx), copies("copy-owner-code", "Copy the code", code.clone(), "The code is copied.", cx)]),
            Modal::Revoke { device, label } => {
                let device = device.clone();
                let done = format!("{label} was removed.");
                (format!("Remove {label}?"), vec![
                    p("The service refuses the device from now on, and previews that it made are no longer shown.".into()),
                    dim("It keeps what it already downloaded. If it was stolen while unlocked, assume that its owner could read what the vault held until now."),
                ], vec![cancel("Keep it", cx), button(t, "modal-ok", if busy { "Removing…" } else { "Remove" }, Kind::Danger, !busy, cx.listener(move |this, _, _, cx| {
                    this.change_in(json!({"op": "revoke", "device": device}), done.clone(), cx)
                })).into_any_element()])
            }
            Modal::AddAccess => {
                let mut body = vec![
                    self.field(t, "A folder with a copy of the storage, or a bucket as s3://bucket/prefix", &self.fields.source),
                ];
                if self.is_bucket(cx) {
                    body.extend([
                        self.field(t, "Address of the storage", &self.fields.endpoint),
                        self.field(t, "Region", &self.fields.region),
                        self.field(t, "Access key", &self.fields.access),
                        self.field(t, "Secret key", &self.fields.secret),
                        dim("Give a key that can only read. It is kept sealed on this computer, and the service never learns about it."),
                    ]);
                } else {
                    let mut choices = row().child(button(t, "choose-source", "Choose a folder", Kind::Plain, true, cx.listener(|this, _, _, cx| this.choose_source(cx))));
                    // The places that the service uses need no typing.
                    for (i, at) in self.buckets().into_iter().enumerate() {
                        let words = format!("Use {at}");
                        choices = choices.child(ui::frame(t, ("use-bucket", i), words.clone().into(), Kind::Plain, true, cx.listener(move |this, _, w, cx| {
                            this.fields.source.update(cx, |f, cx| f.set(&at, None, cx));
                            let to = this.fields.endpoint.read(cx).focus_handle_of();
                            w.focus(&to, cx);
                        })).child(div().max_w(em(260.)).truncate().child(words)));
                    }
                    body.push(choices.into_any_element());
                }
                body.push(dim("It is checked at once: this computer reads a sample from there and compares it with the history that it knows."));
                ("Add a read path".into(), body, vec![cancel("Cancel", cx), ok(if busy { "Adding…" } else { "Add and check" }, cx)])
            }
            Modal::AddSync => ("Synchronize a folder".into(), vec![
                self.field(t, "A folder of this computer", &self.fields.source),
                row().child(button(t, "choose-source", "Choose a folder", Kind::Plain, true, cx.listener(|this, _, _, cx| this.choose_source(cx)))).into_any_element(),
                self.field(t, "A folder of the vault, which is made when it is missing", &self.fields.sync_to),
                dim("Both are merged now and kept the same from then on. A deletion on one side becomes a move to the trash on the other."),
            ], vec![cancel("Cancel", cx), ok(if busy { "Beginning…" } else { "Synchronize" }, cx)]),
            Modal::Passphrase => ("Change the unlock passphrase".into(), vec![
                self.field(t, "Present passphrase", &self.fields.present),
                self.field(t, "New passphrase, at least 10 characters", &self.fields.fresh),
                self.field(t, "Repeat it", &self.fields.repeat),
                dim("It is for this computer only. Your other devices keep theirs."),
            ], vec![cancel("Cancel", cx), ok(if busy { "Changing…" } else { "Change it" }, cx)]),
            Modal::Lock => {
                let names = self.unfinished();
                let mut body = vec![p(match names.len() {
                    0 => "Everything is finished meanwhile.".into(),
                    1 => "This stops now and goes on after the next unlock:".into(),
                    n => format!("These {n} stop now and go on after the next unlock:"),
                })];
                let more = names.len().saturating_sub(5);
                body.extend(names.into_iter().take(5).enumerate().map(|(i, n)| map::spot(div().id(("stops", i)), ("stops", i), n.clone()).role(Role::Label).aria_label(n.clone()).truncate().child(n).into_any_element()));
                if more > 0 {
                    body.push(dim(&format!("and {more} more")));
                }
                ("Lock now?".into(), body, vec![cancel("Keep working", cx), button(t, "modal-ok", "Lock now", Kind::Primary, true, cx.listener(|this, _, w, cx| this.lock(w, cx))).into_any_element()])
            }
            Modal::Forgot => ("The passphrase is forgotten".into(), vec![
                p("Nobody can reset it, not the operator and not support. Your files are not lost while one of these is left:".into()),
                p("Another device that opens the vault. Set this one aside and join again; a device with full access approves it.".into()),
                p("The recovery kit. With it this computer brings every file back, also without the service.".into()),
                dim("Setting the vault aside deletes nothing, here or on the server. If you remember the passphrase, you can go back to it."),
            ], vec![cancel("Try again", cx), button(t, "forgot-kit", "Use the kit", Kind::Plain, !busy, cx.listener(|this, _, w, cx| {
                this.dialogs.dismiss();
                this.dialog_before = None;
                this.open_old(w, cx);
            })).into_any_element(), button(t, "modal-ok", if busy { "Setting aside…" } else { "Set it aside and join again" }, Kind::Primary, !busy, cx.listener(|this, _, _, cx| {
                this.rejoin = true;
                this.switch(Value::Null, cx)
            })).into_any_element()]),
            Modal::Limits => ("Speed limits".into(), vec![
                self.field(t, "Most to send, in MB per second", &self.fields.send),
                self.field(t, "Most to receive, in MB per second", &self.fields.receive),
                self.field(t, &format!("Parts that move at once, from 1 to {}", self.status["mostWorkers"].as_u64().unwrap_or(4)), &self.fields.parts),
                dim("An empty speed is no limit."),
            ], vec![cancel("Cancel", cx), ok("Set", cx)]),
            Modal::Place { name, now, to, .. } => self.routing_dialog(t, name, now, to.as_deref(), busy, cx),
            Modal::WorkerLimits { label, kinds, .. } => {
                let (title, body) = self.worker_limits_dialog(t, label, *kinds, cx);
                (title, body, vec![cancel("Cancel", cx), ok(if busy { "Setting…" } else { "Set" }, cx)])
            }
            Modal::VersionLimit { keep, shown } => self.limit_dialog(t, keep, shown.as_ref(), busy, cx),
            Modal::Keys => ("Keys".into(), {
                // Two columns, so that all show at once; one where there is no room.
                let all = keys::all();
                let half = |part: &[(String, &'static str)]| div().flex_1().min_w(em(400.)).flex().flex_col().gap(em(10.)).children(part.iter().map(|(key, words)| {
                    div().flex().gap(em(12.)).child(div().w(em(130.)).flex_none().text_color(t.text_2).child(key.clone())).child(div().flex_1().min_w(em(0.)).child(*words))
                }));
                let (first, rest) = all.split_at(all.len().div_ceil(2));
                vec![div().flex().flex_wrap().gap_x(em(24.)).gap_y(em(10.)).child(half(first)).child(half(rest)).into_any_element()]
            }, vec![cancel("Close", cx)]),
            Modal::NewKit => ("Replace the recovery kit".into(), vec![
                p("Use this when the kit was lost, never saved, or seen by somebody. It makes a new recovery key and saves its kit in a new file.".into()),
                p("Then you open the saved file once, and this computer covers the history with the new key. Until you open it, nothing in the vault changes.".into()),
                self.field(t, "Passphrase for the kit, if you want one", &self.fields.fresh),
                self.field(t, "Repeat it", &self.fields.repeat),
                dim("Copies of the old kit keep opening what they covered until now, and nothing that comes after."),
            ], vec![cancel("Cancel", cx), ok(if busy { "Saving…" } else { "Choose where to save it" }, cx)]),
            Modal::KitPass { path, use_ } => ("This kit has a passphrase".into(), vec![
                facts(t, vec![("Kit", path.display().to_string())]).into_any_element(),
                self.field(t, "Passphrase of the kit", &self.fields.kit),
                match (use_, busy) {
                    (KitUse::Finish, true) => div().children(self.covered_words().map(|w| dim(&w))).into_any_element(),
                    _ => dim("It was chosen when the kit was saved. It is not the unlock passphrase."),
                },
            ], vec![cancel(if busy { "Go on behind" } else { "Cancel" }, cx), ok(match (use_, busy) {
                (KitUse::Test, true) => "Restoring a test file…",
                (KitUse::Finish, true) => "Covering the history…",
                (KitUse::Renew(_), true) => "Renewing…",
                (KitUse::Renew(_), _) => "Renew it",
                (KitUse::Finish, _) => "Open it and finish",
                (KitUse::Test, _) => "Test it",
                (KitUse::Drill(_), true) => "Opening the kit…",
                (KitUse::Drill(_), _) => "Start the drill",
            }, cx)]),
            Modal::Decide { keep, confirm, gone, .. } => self.decide_dialog(t, keep, confirm, gone, busy, cx),
            Modal::LostEnd => ("Another device warns".into(), vec![
                p("A device that saw a later end of the history shows its revision and digest. Copy both from there and paste them here.".into()),
                self.field(t, "The end that the other device shows", &self.fields.end),
                dim("Next you confirm that this end is given up. Nothing changes before that."),
            ], vec![cancel("Cancel", cx), button(t, "modal-ok", "Go on", Kind::Primary, !busy, cx.listener(|this, _, w, cx| this.name_lost_end(w, cx))).into_any_element()]),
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
            Modal::Note { title, lines } => (title.clone(), lines.iter().enumerate().map(|(i, l)| map::spot(div().id(("said", i)), ("said", i), l.clone()).role(Role::Label).aria_label(l.clone()).child(l.clone()).into_any_element()).collect(), vec![
                copies("copy-note", "Copy", lines.join("\n"), "The text is copied.", cx), cancel("Close", cx)]),
            Modal::Own(own) => {
                let (title, body, buttons, no) = self.own_dialog(t, own, busy, cx);
                (title, body, std::iter::once(cancel(no, cx)).chain(buttons).collect())
            }
            other => {
                let (title, body, buttons, no) = self.share_dialog(t, other, busy, cx)?;
                (title, body, std::iter::once(cancel(no, cx)).chain(buttons).collect())
            }
        };
        let error = open.error.clone();
        // The title and the buttons stay; what is between them scrolls.
        let body = div().id("dialog-body").track_scroll(&self.dialog_scroll).min_h(em(0.)).overflow_y_scroll().flex().flex_col()
            .when(!is_list, |d| d.gap(em(12.)))
            .when(is_list, |d| d.role(Role::ListBox).aria_label(title.clone()))
            .children(body.into_iter().map(|b| div().flex_none().child(b)));
        Some(
            div().id("backdrop").occlude().absolute().inset_0().p(em(16.)).bg(gpui::black().opacity(0.4)).flex().items_center().justify_center()
                .child(
                    div().id("dialog").role(Role::Dialog).aria_label(title.clone()).track_focus(&self.dialog_focus).on_key_down(cx.listener(Self::dialog_key))
                        .occlude().w(em(if matches!(modal, Modal::Keys) { 940. } else { 500. })).max_w_full().max_h_full().p(em(20.)).flex().flex_col().gap(em(12.)).rounded(em(10.)).border_1().border_color(t.border).bg(t.surface).shadow_lg()
                        .child(div().flex_none().child(heading(&title, 15.)))
                        .children(head.into_iter().map(|h| div().flex_none().child(h)))
                        .child(body)
                        .when(!error.is_empty(), |d| d.child(div().id("modal-error").role(Role::Alert).aria_label(error.clone()).flex_none().text_color(t.failure).child(error.clone())))
                        .child(div().flex_none().flex().flex_wrap().justify_end().gap(em(8.)).children(buttons)),
                )
                .into_any_element(),
        )
    }

    /// The dialog about a read path speaks of a bucket.
    fn is_bucket(&self, cx: &App) -> bool {
        self.fields.source.read(cx).text().trim_start().starts_with("s3://")
    }

    /// The buckets that the service says it uses, but for those that this
    /// computer reads already.
    fn buckets(&self) -> Vec<String> {
        let all = self.coverage["targets"].as_array().into_iter().flatten().map(|x| text(x, "location"));
        let known = |at: &str| self.access.iter().any(|a| text(a, "source").trim_end_matches('/') == at.trim_end_matches('/'));
        all.filter(|at| at.starts_with("s3://") && !known(at)).map(str::to_string).collect()
    }

    /// Adds the read path and checks it at once.
    pub(super) fn add_source(&mut self, cx: &mut Context<Self>) {
        let get = |f: &Entity<TextInput>| f.read(cx).text().trim().to_string();
        let f = &self.fields;
        let (source, endpoint, region, access, secret) = (get(&f.source), get(&f.endpoint), get(&f.region), get(&f.access), get(&f.secret));
        if source.is_empty() {
            return self.dialog_error("Choose the folder first.", cx);
        }
        // A name has at most 64 characters; two places never share one.
        let start = source.char_indices().map(|(i, _)| i).find(|i| source.len() - i <= 56).unwrap_or(0);
        let name = source[start..].to_string();
        let taken = |n: &str| self.access.iter().any(|a| text(a, "name") == n && text(a, "source") != source);
        let name = (1..).map(|i| if i == 1 { name.clone() } else { format!("{name} {i}") }).find(|n| !taken(n)).unwrap_or(name);
        let mut request = json!({"op": "access-add", "name": name, "source": source});
        if self.is_bucket(cx) {
            if endpoint.is_empty() {
                return self.dialog_error("Enter the address of the storage.", cx);
            }
            if access.is_empty() || secret.is_empty() {
                return self.dialog_error("Enter the access key and the secret key.", cx);
            }
            for (k, v) in [("endpoint", endpoint), ("region", region), ("accessKey", access), ("secretKey", secret)] {
                if !v.is_empty() {
                    request[k] = json!(v);
                }
            }
        }
        let Some(number) = self.dialogs.number() else { return };
        self.dialogs.work(number);
        self.ask(request, cx, move |this, r, cx| match r {
            Ok(_) => {
                this.dialogs.close(number);
                this.load_evidence(cx);
                this.check_access(Some(name), cx);
            }
            Err(e) if !this.dialogs.fail(number, ui::sentence(&e)) => this.fail(&e, cx),
            Err(_) => {}
        });
        cx.notify();
    }

    fn add_sync(&mut self, cx: &mut Context<Self>) {
        let get = |f: &Entity<TextInput>| f.read(cx).text().trim().to_string();
        let (dir, to) = (get(&self.fields.source), get(&self.fields.sync_to));
        self.change_in(json!({"op": "sync-add", "dir": dir, "to": to}), "The two folders are kept the same from now on.", cx)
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

    pub(super) fn dialog_error(&mut self, why: &str, cx: &mut Context<Self>) {
        if let Some(number) = self.dialogs.number() {
            self.dialogs.fail(number, why.into());
        }
        cx.notify();
    }
}
