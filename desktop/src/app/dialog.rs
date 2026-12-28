//! What the dialogs show and do.

use super::*;

impl Drive {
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

    // -- the fields of a dialog -------------------------------------------------------

    /// The fields of the open dialog in their order, and whether each has
    /// to say something.
    pub(super) fn dialog_fields(&self, cx: &App) -> Vec<(Entity<TextInput>, bool)> {
        let f = &self.fields;
        let list: Vec<(&Entity<TextInput>, bool)> = match self.dialogs.open().map(|o| &o.modal) {
            Some(Modal::Approve { known: Some(_), .. }) => vec![(&f.code, true)],
            Some(Modal::Approve { .. }) => vec![(&f.code, true), (&f.label, true)],
            Some(Modal::Own(super::account::Own::Storage { .. })) => self.own_fields(cx),
            Some(Modal::AddAccess) if self.is_bucket(cx) => {
                vec![(&f.source, true), (&f.endpoint, true), (&f.region, false), (&f.access, true), (&f.secret, true)]
            }
            Some(Modal::AddAccess) => vec![(&f.source, true)],
            Some(Modal::Link { zip: Some(_), found: None, .. }) => Vec::new(),
            Some(Modal::Link { found, .. }) => vec![(if found.is_some() { &f.link_name } else { &f.link }, true)],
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
            Modal::Move { .. } => self.move_chosen(cx),
            Modal::Approve { .. } => self.approve(cx),
            Modal::Own(_) => self.finish_own(cx),
            Modal::AddAccess => self.add_source(cx),
            Modal::AddSync => self.add_sync(cx),
            Modal::Link { .. } => self.follow_link(cx),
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
        if self.chooser_key(e, window, cx) {
            cx.stop_propagation();
            return cx.notify();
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
        let focused = self.dialog_focus.is_focused(window) && window.last_input_was_keyboard();
        let is_list = matches!(modal, Modal::Versions { .. });
        let cancel = |label: &'static str, cx: &mut Context<Self>| button(t, "modal-cancel", label, Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx))).into_any_element();
        let p = |s: String| div().child(s).into_any_element();
        let dim = |s: &str| div().text_color(t.dim).child(s.to_string()).into_any_element();
        let busy = open.busy;
        let ok = |label: &str, cx: &mut Context<Self>| button(t, "modal-ok", label.to_string(), Kind::Primary, !busy, cx.listener(|this, _, w, cx| this.finish_dialog(w, cx))).into_any_element();
        let copies = |id: &'static str, label: &'static str, what: String, said: &'static str, cx: &mut Context<Self>| button(t, id, label, Kind::Plain, true, cx.listener(move |this, _, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(what.clone()));
            this.say(said, cx);
        })).into_any_element();
        let (title, body, buttons): (String, Vec<El>, Vec<El>) = match modal {
            Modal::Move { items, job, .. } => {
                let may = self.chosen_folder().is_some_and(|x| x.1);
                let saves = self.links.choosing.is_some();
                let words = if saves { "Save here" } else if job.is_some() { "Upload here" } else { "Move here" };
                (match (job, &items[..]) { _ if saves => "Where to save it?".into(), (Some((_, name)), _) => format!("Where to put {name}?"), (_, [one]) => format!("Move {} to", one.1), _ => format!("Move {} to", ui::plural(items.len(), "item")) }, Vec::new(), vec![cancel("Cancel", cx),
                    ui::unless(button(t, "modal-ok", words, Kind::Primary, may && !busy, cx.listener(|this, _, w, cx| this.finish_dialog(w, cx))), may, "They are in this folder already.").into_any_element()])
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
                        if v["purged"] == true { ", deleted forever".into() } else { v["size"].as_u64().map(|n| format!(", {}", ui::size(n))).unwrap_or_default() });
                    option(t, ("version-row", i), format!("{at}. {more}{}", if current { ", current" } else { "" }), on == i, focused)
                        .h_auto().min_h(em(44.)).py(em(4.))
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
                                format!("Delete revision {rev} of {name} forever?"),
                                format!("Only this old version goes, which has {size}. The current one and the others stay."),
                                format!("The version of revision {rev} is deleted forever."),
                            );
                            d.child(icon_button(t, ("version-purge", i), "trash", format!("Delete the version of revision {rev} forever"), cx.listener(move |this, _, _, cx| {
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
                ], vec![cancel("Keep", cx), button(t, "modal-ok", if busy { "Deleting…" } else { "Delete forever" }, Kind::Danger, !busy, cx.listener(move |this, _, _, cx| {
                    this.change_in(request.clone(), done.clone(), cx)
                })).into_any_element()])
            }
            Modal::Cleanup(what) => {
                let gone = what["expiring"].as_array().cloned().unwrap_or_default();
                let mut body = Vec::new();
                if !gone.is_empty() {
                    body.push(p(format!("{} past 30 days in the trash {} deleted forever now:", ui::plural(gone.len(), "item"), if gone.len() == 1 { "is" } else { "are" })));
                    body.extend(gone.iter().take(8).map(|x| dim(&format!("{}, {}", text(x, "path"), ui::size(x["bytes"].as_u64().unwrap_or(0))))));
                    if gone.len() > 8 {
                        body.push(dim(&format!("and {} more", gone.len() - 8)));
                    }
                }
                let old = what["versions"].as_u64().unwrap_or(0) as usize;
                if old > 0 {
                    body.push(p(format!("{} beyond your rule {} deleted forever now too.", ui::plural(old, "earlier version"), if old == 1 { "is" } else { "are" })));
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
            Modal::Taken { items, from, to, taken } => {
                let (rest, all) = (items.iter().filter(|i| !taken.iter().any(|t| t.0 == i.0)).cloned().collect::<Vec<_>>(), items.clone());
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
                    dim("It can then also add and remove devices, this one too, and delete files forever.")
                } else if *owner == Some(true) {
                    dim("It can also add and remove devices, this one too, and delete files forever. Turn this off for a device that is not yours alone.")
                } else {
                    dim(&format!("It will be able to {}. It cannot add or remove devices or delete files forever.", devices::can(asks)))
                });
                (known.as_ref().map_or_else(|| "Approve a new device".to_string(), |label| format!("Full access for {label}")), body, vec![cancel("Cancel", cx), ok(if busy { "Approving…" } else { "Approve" }, cx)])
            }
            Modal::AskOwner { code, expires, .. } => ("Full access for this computer".into(), vec![
                p("On a device with full access, open Devices and enter this code there.".into()),
                div().id("owner-code").role(Role::Label).aria_label(code.clone()).py(em(14.)).rounded(em(6.)).bg(t.well).flex().justify_center()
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
            Modal::Link { zip, found, folder, unzip } => self.link_dialog(t, zip.as_ref().map(|z| &*z.1), found.as_ref(), folder, *unzip, cx),
            Modal::Lend { path, lines } => self.lend_dialog(t, path, *lines, cx),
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
                    div().flex().gap(em(12.)).child(div().w(em(130.)).flex_none().text_color(t.dim).child(key.clone())).child(div().flex_1().min_w(em(0.)).child(*words))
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
        let chooser = self.chooser(t, cx);
        let moves = chooser.is_some();
        let wide = match modal {
            Modal::Move { .. } => chooser::WIDE,
            Modal::Keys => 940.,
            Modal::Versions { .. } => 640.,
            Modal::Purge { .. } | Modal::Back { .. } | Modal::Lock | Modal::Note { .. } => 360.,
            Modal::Taken { .. } | Modal::Revoke { .. } => 400.,
            _ => 500.,
        };
        // The title and the buttons stay; what is between them scrolls.
        let body = match chooser {
            Some(c) => div().min_h(em(0.)).flex_shrink(1.).flex().flex_col().child(c).into_any_element(),
            None => div().id("dialog-body").track_scroll(&self.dialog_scroll).min_h(em(0.)).overflow_y_scroll().flex().flex_col()
                .map(|d| if is_list { d.role(Role::ListBox).aria_label(title.clone()) } else { d.gap(em(12.)).p(em(12.)) })
                .children(body.into_iter().map(|b| div().flex_none().child(b))).into_any_element(),
        };
        Some(
            div().id("backdrop").occlude().absolute().inset_0().p(em(16.)).bg(theme::black(0.38)).flex().items_center().justify_center()
                .child(
                    div().id("dialog").role(Role::Dialog).aria_label(title.clone()).track_focus(&self.dialog_focus).on_key_down(cx.listener(Self::dialog_key))
                        .occlude().w(em(wide)).max_w_full().max_h_full().flex().flex_col().rounded(em(4.)).border_1().border_color(t.edge).bg(t.panel)
                        .shadow(vec![theme::lit(), gpui::BoxShadow::new(px(0.), px(18.), theme::black(0.5)).blur_radius(px(50.))])
                        .child(div().min_h(em(if moves { 44. } else { 45. })).px(em(12.)).py(em(8.)).flex_none().flex().items_center().rounded_t(em(3.)).bg(t.heading()).shadow(vec![theme::lit()]).when(!moves, |d| d.border_b_1().border_color(t.seam)).child(heading(&title, 13.)))
                        .child(body)
                        .when(!error.is_empty(), |d| d.child(map::spot(div().id("modal-error"), "modal-error", error.clone()).role(Role::Alert).aria_label(error.clone()).flex_none().px(em(12.)).pb(em(8.)).child(trouble(t.failure, error.clone()))))
                        .child(div().min_h(em(if moves { 44. } else { 45. })).px(em(12.)).py(em(8.)).flex_none().flex().flex_wrap().items_center().justify_end().gap(em(8.)).rounded_b(em(3.)).bg(t.heading()).shadow(vec![theme::lit()]).when(!moves, |d| d.border_t_1().border_color(t.seam)).children(buttons)),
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
