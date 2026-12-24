//! The shared folders: each is a vault of its own beside the own one. The
//! window shows one vault at a time, and every request names the shared
//! folder that it is about.

use super::*;

/// The daemon asks for the unlock passphrase before the first shared folder.
pub(super) const NEEDS_PASSPHRASE: &str = "the first shared folder needs the unlock passphrase";
/// What a person knows before they put something into a shared folder.
pub(super) const TELL: &str = "The owner of this folder can recover and read everything that is put into it, also later and without this service.";

const ROLES: [(&str, &str, &str); 3] = [
    ("read", "Can look", "Opens and downloads the files."),
    ("contribute", "Can change", "Also adds, changes, renames and moves files, and puts them into the trash."),
    ("manage", "Acts for you", "Also invites and removes people, and deletes for good. Only for somebody whom you trust with everything in this folder."),
];

pub(super) fn role_words(role: &str) -> &'static str {
    match role {
        "owner" => "yours",
        "manage" => "you manage it",
        "contribute" => "you can change it",
        _ => "you can look",
    }
}

pub(super) fn role_of(role: &str) -> &'static str {
    ROLES.iter().find(|r| r.0 == role).map_or("Owns it", |r| r.1)
}

/// What a confirmation asks about, and the request that it sends.
#[derive(Debug, Clone, PartialEq)]
pub struct Sure {
    pub request: Value,
    pub title: String,
    pub lines: Vec<String>,
    pub yes: &'static str,
    pub done: String,
}

impl Drive {
    fn shares(&self) -> &[Value] {
        self.whole["shared"].as_array().map_or(&[], Vec::as_slice)
    }

    pub(super) fn share(&self, vault: &str) -> Option<&Value> {
        self.shares().iter().find(|s| text(s, "vault") == vault)
    }

    /// The shared folder on screen; none for the own vault.
    pub(super) fn here_shared(&self) -> Option<&Value> {
        self.share(self.shared.as_deref()?)
    }

    fn name_of_share(&self, vault: &str) -> String {
        let name = self.share(vault).and_then(|s| s["name"].as_str());
        name.map_or_else(|| format!("Shared folder {}", vault.get(..8).unwrap_or("")), str::to_string)
    }

    /// Names the vault that a request is about, unless it concerns the
    /// whole computer or says so itself.
    pub(super) fn about(&self, mut request: Value) -> Value {
        if let Some(v) = &self.shared
            && request["vault"].is_null()
            && ipc::about_one_vault(text(&request, "op"))
        {
            request["vault"] = json!(v);
        }
        request
    }

    /// The state of the computer as the vault on screen has it. A shared
    /// folder that is gone gives the own vault back.
    pub(super) fn status_here(&mut self, whole: Value) -> Value {
        self.whole = whole;
        let mut s = self.whole.clone();
        match self.here_shared() {
            Some(f) if f["state"] == "here" && f["locked"] != true => {
                let f = f.clone();
                s["vault"] = f["vault"].clone();
                s["locked"] = json!(false);
                for k in ["online", "head", "securityWarning", "mount", "syncs"] {
                    s[k] = f[k].clone();
                }
                // These are about the own vault.
                for k in ["updateNeeded", "denied", "independent", "removed"] {
                    s[k] = Value::Null;
                }
            }
            _ if s["vault"].is_null() && s["sharedLocked"] == true => {
                s["vault"] = json!("shared folders");
                s["locked"] = json!(true);
            }
            _ => {}
        }
        s
    }

    /// Leaves the shared folder on screen when it is no longer open here.
    pub(super) fn drop_lost_share(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.shared.clone() else { return };
        // Until the state was read once, nothing is known to be lost.
        let ok = self.here_shared().is_some_and(|f| f["state"] == "here" && f["locked"] != true);
        if ok || self.whole["shared"].is_null() {
            return;
        }
        let removed = self.here_shared().is_some_and(|f| f["state"] == "removed");
        let name = self.name_of_share(&v);
        self.choose_vault(None, cx);
        if removed {
            self.fail(&format!("you no longer have access to {name}. Its keys are gone from this computer; files that you downloaded stay"), cx);
        }
    }

    /// Shows another vault: a shared folder, or the own one.
    pub(super) fn choose_vault(&mut self, to: Option<String>, cx: &mut Context<Self>) {
        if self.shared == to {
            self.view = View::Files;
            self.drawer = false;
            return cx.notify();
        }
        if self.shared.is_none() && !self.vault.is_null() {
            self.own_name = self.title();
        }
        self.forget(cx);
        self.place = None;
        self.shared = to;
        let whole = std::mem::take(&mut self.whole);
        self.status = self.status_here(whole);
        self.online = self.status["online"] == true;
        self.head = self.status["head"].as_u64().unwrap_or(0);
        self.phase = if self.status["vault"].is_null() { Phase::NoVault } else if self.status["locked"] == true { Phase::Locked } else { Phase::Open };
        // A locked window has the keyboard in its field.
        self.refocus = self.phase != Phase::Locked;
        if self.phase == Phase::Open {
            self.load(cx);
            self.load_evidence(cx);
            self.load_pairings(cx);
        }
        cx.notify();
    }

    fn open_share(&mut self, vault: &str, cx: &mut Context<Self>) {
        match self.share(vault) {
            Some(f) if f["state"] == "here" && f["locked"] != true => self.choose_vault(Some(vault.into()), cx),
            Some(_) => {
                self.drawer = false;
                self.dialogs.show(Modal::ShareState { vault: vault.into() });
                cx.notify();
            }
            None => {}
        }
    }

    // -- the sidebar ------------------------------------------------------------------

    /// The own vault, while a shared folder is on screen.
    pub(super) fn own_entry(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        self.shared.as_ref()?;
        let name = match (self.whole["vault"].is_null(), self.own_name.is_empty()) {
            (true, _) => "Set up a vault of your own".to_string(),
            (_, true) => "Your own files".to_string(),
            _ => self.own_name.clone(),
        };
        Some(nav(t, "own", name.clone(), false).font_weight(FontWeight::SEMIBOLD).on_click(cx.listener(|this, _, _, cx| this.choose_vault(None, cx)))
            .child(icon("vault", t.text)).child(div().truncate().child(name)).into_any_element())
    }

    /// The shared folders, each with what it waits for or what one may do.
    /// `tree` stands below the one on screen.
    pub(super) fn shares_section(&self, t: Theme, tree: Option<El>, cx: &mut Context<Self>) -> El {
        let mut tree = tree;
        let rows: Vec<El> = self.shares().iter().enumerate().flat_map(|(i, f)| {
            let vault = text(f, "vault").to_string();
            let on = self.shared.as_ref() == Some(&vault);
            let name = self.name_of_share(&vault);
            let stuck = f["jobs"]["blocked"].as_u64().unwrap_or(0) + f["jobs"]["failed"].as_u64().unwrap_or(0);
            let (note, bad) = match text(f, "state") {
                "here" if f["securityWarning"].is_string() || f["kitMissing"] == true || stuck > 0 => ("needs you", true),
                "here" if f["locked"] == true => ("closed", false),
                "here" => (role_words(text(f, "role")), false),
                "joining" => ("waits", false),
                "removed" => ("ended", true),
                _ => ("needs you", true),
            };
            let row = nav(t, ("share", i), format!("{name}, {note}"), on && self.view == View::Files)
                .on_click(cx.listener(move |this, _, w, cx| {
                    if this.shared.as_ref() == Some(&vault) {
                        let root = text(&this.vault, "root").to_string();
                        return this.open_folder(&root, w, cx);
                    }
                    this.open_share(&vault, cx)
                }))
                .child(icon("devices", t.text)).child(div().flex_1().min_w(em(0.)).truncate().child(name))
                .child(div().flex_none().text_size(em(12.)).text_color(if bad { t.pending } else { t.text_2 }).child(note)).into_any_element();
            [Some(row), on.then(|| tree.take()).flatten()].into_iter().flatten().collect::<Vec<_>>()
        }).collect();
        div().flex().flex_col().gap(em(1.)).min_h(em(0.)).flex_shrink(1.).pt(em(12.))
            .child(div().flex().items_center().px(em(8.)).child(div().flex_1().text_color(t.text_2).child(heading("Shared folders", 12.)))
                .child(icon_button(t, "share-add", "plus", "New or joined shared folder", cx.listener(|this, c: &gpui::ClickEvent, w, cx| {
                    let mut items = vec![(browse::Act::JoinShare, "Join with a code".into())];
                    if this.whole["vault"].is_string() {
                        items.insert(0, (browse::Act::NewShare, "New shared folder".into()));
                    }
                    this.open_menu(c.position(), items, w, cx)
                }))))
            .children(rows)
            .when_some(self.whole["sharedProblem"].as_str(), |d, why| d.child(div().px(em(8.)).text_size(em(12.)).text_color(t.pending).child(format!("They are closed: {why}"))))
            .into_any_element()
    }

    /// The shared folders on the page that sets this computer up, for a
    /// person who has no vault of their own.
    pub(super) fn shares_line(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let mut out: Vec<El> = self.shares().iter().enumerate().map(|(i, f)| {
            let vault = text(f, "vault").to_string();
            let words = match text(f, "state") { "here" => role_words(text(f, "role")), "joining" => "waits for the approval of its owner", "removed" => "you no longer have access", _ => "it is not joined" };
            line(t).child(two(t, self.name_of_share(&vault), words.into()))
                .child(button(t, ("open-share", i), "Open", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.open_share(&vault, cx)))).into_any_element()
        }).collect();
        out.push(row().child(button(t, "join-share", "Join a shared folder with a code", Kind::Quiet, true, cx.listener(|this, _, _, cx| this.ask_join_share(cx))).px(em(0.))).into_any_element());
        out
    }

    // -- to make and to join ----------------------------------------------------------

    /// Asks for the name of a new shared folder; with `from` it takes what
    /// is in that folder of the own vault.
    pub(super) fn ask_new_share(&mut self, from: Option<(String, String)>, cx: &mut Context<Self>) {
        let name = from.as_ref().map_or(String::new(), |f| f.1.clone());
        self.fields.name.update(cx, |f, cx| f.set(&name, None, cx));
        self.dialogs.show(Modal::NewShare { from, pass: false });
        cx.notify();
    }

    pub(super) fn ask_join_share(&mut self, cx: &mut Context<Self>) {
        self.fields.invite.update(cx, |f, cx| f.set("", None, cx));
        let host = self.host.clone();
        self.fields.device.update(cx, |f, cx| if f.text().is_empty() { f.set(&host, None, cx) });
        self.dialogs.show(Modal::JoinShare { offers: Vec::new(), pass: false });
        let number = self.dialogs.number();
        // Those of the account, for a further device of the same person.
        self.ask(json!({"op": "share-offers"}), cx, move |this, r, _| {
            if this.dialogs.number() == number
                && let (Ok(v), Some(dialogs::Open { modal: Modal::JoinShare { offers, .. }, .. })) = (r, this.dialogs.open_mut())
            {
                *offers = v["offers"].as_array().cloned().unwrap_or_default();
            }
        });
        cx.notify();
    }

    /// Sends a request that may need the unlock passphrase, and then shows
    /// its field.
    fn with_ring(&mut self, mut request: Value, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Value, &mut Context<Self>) + 'static) {
        let Some(number) = self.dialogs.number() else { return };
        let typed = self.fields.present.read(cx).text();
        if !typed.is_empty() {
            request["passphrase"] = json!(typed);
        }
        self.dialogs.work(number);
        self.ask(request, cx, move |this, r, cx| match r {
            Ok(v) => {
                this.dialogs.close(number);
                then(this, v, cx);
            }
            Err(e) if e == NEEDS_PASSPHRASE => {
                this.dialogs.fail(number, String::new());
                if let Some(o) = this.dialogs.open_mut().filter(|o| o.number == number)
                    && let Modal::NewShare { pass, .. } | Modal::JoinShare { pass, .. } = &mut o.modal
                {
                    *pass = true;
                }
            }
            Err(e) if !this.dialogs.fail(number, ui::sentence(&e)) => this.fail(&e, cx),
            Err(_) => {}
        });
        cx.notify();
    }

    pub(super) fn make_share(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::NewShare { from, .. }) = self.dialogs.open().map(|o| &o.modal) else { return };
        let from = from.clone();
        let name = self.fields.name.read(cx).text().trim().to_string();
        if name.is_empty() {
            return self.dialog_error("Give the folder a name.", cx);
        }
        self.with_ring(json!({"op": "share-create", "name": name}), cx, move |this, v, cx| {
            let vault = text(&v, "vault").to_string();
            match v["kitProblem"].as_str().or(v["nameProblem"].as_str()) {
                Some(why) => this.fail(&format!("{name} is made, but not finished: {why}. The drive tries it again by itself"), cx),
                None => this.say(format!("{name} is ready. Only you have access until you invite somebody."), cx),
            }
            if let Some((id, _)) = from {
                // Nobody else is in the new folder, so nobody gains access.
                let request = json!({"op": "share-move", "to": vault, "items": [id], "becomes": true});
                this.look_at_move(request, false, cx);
            }
        });
    }

    pub(super) fn join_share(&mut self, vault: Option<String>, cx: &mut Context<Self>) {
        let get = |f: &Entity<TextInput>| f.read(cx).text().trim().to_string();
        let (code, label) = (get(&self.fields.invite), get(&self.fields.device));
        if code.is_empty() && vault.is_none() {
            return self.dialog_error("Enter the code of the invitation.", cx);
        }
        let mut request = json!({"op": "share-join", "label": label});
        match vault { Some(v) => request["vault"] = json!(v), None => request["code"] = json!(code) }
        self.with_ring(request, cx, |this, v, cx| {
            // Its code comes with the answer, before the next look at the state.
            let vault = text(&v, "vault").to_string();
            if this.share(&vault).is_none() {
                let entry = json!({"vault": vault, "state": "joining", "role": v["role"], "fingerprint": v["fingerprint"], "expiresAt": v["expiresAt"]});
                match this.whole["shared"].as_array_mut() { Some(list) => list.push(entry), None => this.whole["shared"] = json!([entry]) }
            }
            this.dialogs.show(Modal::ShareState { vault });
            cx.notify();
        });
    }

    // -- the people -------------------------------------------------------------------

    pub(super) fn load_people(&mut self, cx: &mut Context<Self>) {
        let Some(vault) = self.shared.clone() else { return };
        self.read(Reading::People, json!({"op": "share-people", "vault": vault}), cx, |this, r, _| {
            this.was_read(View::People, &r);
            if let Ok(v) = r {
                this.people = v["people"].as_array().cloned().unwrap_or_default();
            }
        });
    }

    /// The person who asks to join with a device: name and role.
    pub(super) fn person_of(&self, pairing: &Value) -> Option<(String, String)> {
        let member = pairing["member"].as_str()?;
        let p = self.people.iter().find(|p| text(p, "member") == member);
        let name = p.and_then(|p| p["name"].as_str()).unwrap_or("somebody whose name cannot be read");
        Some((name.into(), p.map_or("read", |p| text(p, "role")).into()))
    }

    pub(super) fn invite(&mut self, cx: &mut Context<Self>) {
        let (Some(vault), Some(o)) = (self.shared.clone(), self.dialogs.open()) else { return };
        let Modal::Invite { role } = o.modal else { return };
        let number = o.number;
        let name = self.fields.name.read(cx).text().trim().to_string();
        if name.is_empty() {
            return self.dialog_error("Enter the name of the person.", cx);
        }
        self.dialogs.work(number);
        self.ask(json!({"op": "share-invite", "vault": vault, "name": name, "role": role}), cx, move |this, r, cx| match r {
            Ok(v) => {
                this.dialogs.close(number);
                this.dialogs.show(Modal::Invited { name, code: text(&v, "code").into(), service: text(&v, "service").into(), expires: v["expiresAt"].as_i64().unwrap_or(0) });
                this.load_people(cx);
            }
            Err(e) if !this.dialogs.fail(number, ui::sentence(&e)) => this.fail(&e, cx),
            Err(_) => {}
        });
        cx.notify();
    }

    fn ask_sure(&mut self, sure: Sure, cx: &mut Context<Self>) {
        self.dialogs.show(Modal::Sure(sure));
        cx.notify();
    }

    pub(super) fn people_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let Some(f) = self.here_shared() else { return div().into_any_element() };
        let vault = text(f, "vault").to_string();
        let title = self.name_of_share(&vault);
        let (mine, manages) = (f["mine"] == true, f["mayManage"] == true);
        let mut body: Vec<El> = Vec::new();
        if f["kitMissing"] == true {
            body.push(notice(t, "The recovery key is not in your vault yet", "Until it is, you cannot invite anybody. The drive tries it again by itself while your own vault is open and the service answers.", vec![]));
        }
        if manages {
            body.push(row().child(ui::unless(button(t, "invite", "Invite a person", Kind::Primary, self.online, cx.listener(|this, _, _, cx| {
                this.fields.name.update(cx, |f, cx| f.set("", None, cx));
                this.dialogs.show(Modal::Invite { role: "read" });
                cx.notify();
            })), self.online, AWAY)).into_any_element());
        }
        body.push(section("Who has access").into_any_element());
        body.push(line(t).child(two(t, if mine { "You".into() } else { "The owner".into() }, "Owns the folder, and can recover and read everything in it".into())).into_any_element());
        if let Some(why) = &self.unread {
            body.push(div().text_color(t.text_2).child(why.clone()).into_any_element());
        }
        for (i, p) in self.people.iter().enumerate() {
            let me = p["me"] == true;
            let name = p["name"].as_str().unwrap_or("A name that cannot be read").to_string();
            let devices: Vec<&str> = p["devices"].as_array().into_iter().flatten().map(|d| text(d, "label")).collect();
            let state = if p["mustRemove"] == true {
                "Left, or is missing on the service, and still has keys. Remove this person".to_string()
            } else if text(p, "state") == "expired" {
                "The invitation ended without an answer".into()
            } else if text(p, "state") == "invited" {
                format!("Invited. The code works until {}", ui::when(p["expiresAt"].as_i64().unwrap_or(0)))
            } else if devices.is_empty() {
                "Accepted. No device is approved yet".into()
            } else {
                format!("On {}", devices.join(", "))
            };
            let sure = Sure {
                request: json!({"op": "share-remove", "vault": vault, "member": p["member"]}),
                title: format!("Remove {name}?"),
                lines: vec!["Every device of this person loses its access to the server and to everything new at once.".into(),
                    "What they downloaded stays with them. Nobody can take that back.".into()],
                yes: "Remove", done: format!("{name} was removed."),
            };
            body.push(line(t).child(two(t, if me { format!("{name} (you)") } else { name }, format!("{}. {state}", role_of(text(p, "role"))))
                    .when(p["mustRemove"] == true, |d| d.text_color(t.failure)))
                .when(manages && !me, |d| d.child(ui::unless(button(t, ("remove-person", i), "Remove", Kind::Danger, self.online, cx.listener(move |this, _, _, cx| this.ask_sure(sure.clone(), cx))), self.online, AWAY)))
                .into_any_element());
        }
        body.push(div().text_color(t.text_2).child("Each device joins with a code of its own, which you compare under Devices.").into_any_element());
        if mine {
            body.push(section("The folder").into_any_element());
            body.push(row().items_end().child(div().w(em(320.)).child(self.field(t, "Name of the folder", &self.fields.vault)))
                .child(button(t, "name-vault", "Save", Kind::Plain, self.online && !self.runs("name-vault"), cx.listener(|this, _, _, cx| this.name_vault(cx)))).into_any_element());
            body.push(self.limit_line(t, cx));
            let sure = Sure {
                request: json!({"op": "share-recovery-key", "vault": vault}),
                title: format!("A new recovery key for {title}?"),
                lines: vec!["Do this if somebody saw the kit of this folder. The new kit goes into your vault first, and then the old one opens nothing new.".into(),
                    "It takes a while in a large folder, and goes on where it stopped.".into()],
                yes: "Make a new key", done: "The new recovery key is in use, and its kit is in your vault.".into(),
            };
            body.push(line(t).child(two(t, "Recovery key".into(), "It is in your own vault, in the folder Recovery keys of shared folders. So your one kit reaches this folder too.".into()))
                .child(button(t, "share-key", "Replace", Kind::Plain, self.online, cx.listener(move |this, _, _, cx| this.ask_sure(sure.clone(), cx)))).into_any_element());
        } else {
            let sure = Sure {
                request: json!({"op": "share-leave", "vault": vault}),
                title: format!("Leave {title}?"),
                lines: vec!["You lose your access, and this computer its keys and transfers for this folder. Files that you downloaded stay.".into(),
                    "To come back you need a new invitation.".into()],
                yes: "Leave", done: format!("You left {title}."),
            };
            body.push(row().pt(em(18.)).child(button(t, "leave-share", "Leave this folder", Kind::Danger, self.online, cx.listener(move |this, _, _, cx| this.ask_sure(sure.clone(), cx)))).into_any_element());
        }
        self.page(t, "People", vec![], body, cx)
    }

    // -- what goes into a shared folder -----------------------------------------------

    /// Whether the person still has to hear who can read what they put into
    /// the folder on screen.
    pub(super) fn untold(&self, vault: Option<&str>) -> bool {
        vault.and_then(|v| self.share(v)).is_some_and(|f| f["told"] != true && f["mine"] != true)
    }

    /// The person read it: goes on with what waited for it.
    fn told(&mut self, vault: String, cx: &mut Context<Self>) {
        let Some(number) = self.dialogs.number() else { return };
        self.dialogs.work(number);
        self.ask(json!({"op": "share-told", "vault": vault.clone()}), cx, move |this, r, cx| {
            if let Err(e) = r {
                if !this.dialogs.fail(number, ui::sentence(&e)) {
                    this.fail(&e, cx);
                }
                return;
            }
            for f in this.whole["shared"].as_array_mut().into_iter().flatten() {
                if text(f, "vault") == vault {
                    f["told"] = json!(true);
                }
            }
            let Some(dialogs::Open { modal: Modal::Told { chosen, folder, .. }, .. }) = this.dialogs.open_mut().filter(|o| o.number == number) else { return };
            let (chosen, folder) = (std::mem::take(chosen), std::mem::take(folder));
            this.dialogs.close(number);
            this.upload(chosen, folder, cx);
        });
        cx.notify();
    }

    /// Asks which vault the selected items go to.
    pub(super) fn ask_share_move(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.list.picked().iter().map(|e| text(e, "id").to_string()).collect();
        let to = self.vaults_to();
        if ids.is_empty() || to.is_empty() {
            return;
        }
        self.dialogs.show(Modal::ToVault { ids, to, copy: !self.can_write() });
        cx.notify();
    }

    /// The other vaults that this person may add to: identifier and name.
    pub(super) fn vaults_to(&self) -> Vec<(Option<String>, String)> {
        let own = (self.shared.is_some() && self.whole["vault"].is_string())
            .then(|| (None, if self.own_name.is_empty() { "Your own files".into() } else { self.own_name.clone() }));
        let shares = self.shares().iter().filter(|f| f["mayChange"] == true && f["state"] == "here" && f["locked"] != true && self.shared.as_deref() != Some(text(f, "vault")));
        own.into_iter().chain(shares.map(|f| (Some(text(f, "vault").to_string()), self.name_of_share(text(f, "vault"))))).collect()
    }

    /// Asks what a move does, and shows who gains access before it starts.
    /// Without `ask` it starts at once.
    fn look_at_move(&mut self, request: Value, ask: bool, cx: &mut Context<Self>) {
        self.ask(request.clone(), cx, move |this, r, cx| {
            let plan = match r {
                Ok(v) => v,
                Err(e) => return this.fail(&e, cx),
            };
            let mut request = request;
            request["confirm"] = plan["confirm"].clone();
            if ask {
                this.dialogs.show(Modal::Audience { request, plan });
            } else {
                this.ask(request, cx, |this, r, cx| if let Err(e) = r { this.fail(&format!("the shared folder is made and empty; the files stay where they are: {e}"), cx) });
            }
        });
    }

    fn start_move(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.dialogs.open() else { return };
        let Modal::Audience { request, .. } = &o.modal else { return };
        let (number, request) = (o.number, request.clone());
        let to = request["to"].as_str().map(str::to_string);
        self.dialogs.work(number);
        let go = move |this: &mut Self, cx: &mut Context<Self>| this.ask(request, cx, move |this, r, cx| match r {
            Ok(_) => {
                this.dialogs.close(number);
                this.say("It is on its way. The bar above says how far it is.", cx);
            }
            Err(e) if !this.dialogs.fail(number, ui::sentence(&e)) => this.fail(&e, cx),
            Err(_) => {}
        });
        // The dialog said it, and its button answered.
        match to.filter(|v| self.untold(Some(v))) {
            Some(v) => self.ask(json!({"op": "share-told", "vault": v}), cx, move |this, r, cx| match r {
                Ok(_) => go(this, cx),
                Err(e) => { this.dialogs.fail(number, ui::sentence(&e)); }
            }),
            None => go(self, cx),
        }
        cx.notify();
    }

    /// The moves between the vaults, until the person takes them off.
    pub(super) fn moves_bar(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        self.whole["moves"].as_array().into_iter().flatten().enumerate().map(|(i, m)| {
            let state = text(m, "state");
            let what = if m["copy"] == true { "copied" } else { "moved" };
            let far = format!("{} of {}", m["filesDone"], ui::plural(m["files"].as_u64().unwrap_or(0) as usize, "file"));
            let why = m["reason"].as_str().map_or(String::new(), |r| format!(" {}", ui::sentence(r)));
            let words = match state {
                "moving" => format!("{} is being {what}: {far}.{why}", text(m, "title")),
                "complete" => format!("{} is {what}.", text(m, "title")),
                _ => format!("{} was not {what} completely: {far}.{why}", text(m, "title")),
            };
            let bad = matches!(state, "failed" | "canceled");
            let act = |id: &'static str, label: &'static str, change: &'static str, cx: &mut Context<Self>| {
                let request = json!({"op": "move-change", "move": m["move"], "change": change});
                button(t, (id, i), label, Kind::Plain, true, cx.listener(move |this, _, _, cx| this.change("move", request.clone(), "", cx))).into_any_element()
            };
            let mut acts = Vec::new();
            if bad { acts.push(act("move-again", "Try again", "resume", cx)) }
            acts.push(if state == "moving" { act("move-stop", "Stop", "cancel", cx) } else { act("move-off", "Close", "forget", cx) });
            map::spot(div().id(("move", i)), ("move", i), words.clone()).role(Role::Status).aria_label(words.clone()).flex().items_center().gap(em(10.)).px(em(16.)).py(em(8.))
                .bg(if bad { t.failure.opacity(0.12) } else { t.surface }).border_b_1().border_color(t.border)
                .child(icon(if bad { "warn" } else { "transfers" }, if bad { t.failure } else { t.text_2 })).child(div().flex_1().min_w(em(0.)).child(words)).children(acts).into_any_element()
        }).collect()
    }

    // -- the dialogs ------------------------------------------------------------------

    /// Title, body and buttons of a dialog about shared folders. The button
    /// that says no is not among them.
    pub(super) fn share_dialog(&self, t: Theme, modal: &Modal, busy: bool, cx: &mut Context<Self>) -> Option<(String, Vec<El>, Vec<El>, &'static str)> {
        let p = |s: &str| div().child(s.to_string()).into_any_element();
        let dim = |s: &str| div().text_color(t.text_2).child(s.to_string()).into_any_element();
        let ok = |label: &str, cx: &mut Context<Self>| button(t, "modal-ok", label.to_string(), Kind::Primary, !busy, cx.listener(|this, _, w, cx| this.finish_dialog(w, cx))).into_any_element();
        let code_box = |id: &'static str, code: &str| div().id(id).role(Role::Label).aria_label(code.to_string()).p(em(14.)).rounded(em(6.)).bg(t.sunken)
            .font_family("JetBrains Mono").text_size(em(14.)).child(code.to_string()).into_any_element();
        let copy = |what: String, cx: &mut Context<Self>| button(t, "copy-share-code", "Copy the code", Kind::Primary, true, cx.listener(move |this, _, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(what.clone()));
            this.say("The code is copied.", cx);
        })).into_any_element();
        let pass_field = || self.field(t, "Unlock passphrase of this computer. It locks the keys of the shared folders too", &self.fields.present);
        Some(match modal {
            Modal::NewShare { from, pass } => {
                let mut body = vec![self.field(t, "Name of the folder", &self.fields.name)];
                if from.is_some() {
                    body.push(p("Everything in the folder is copied into the shared one and read back. Then the old folder goes to the trash. Earlier versions stay there."));
                }
                if *pass { body.push(pass_field()) }
                body.push(dim("It is a vault of its own that belongs to you. Its recovery key is kept in your own vault, and what it holds counts for your storage."));
                ("New shared folder".into(), body, vec![ok(if busy { "Making it…" } else { "Create" }, cx)], "Cancel")
            }
            Modal::JoinShare { offers, pass } => {
                let mut body = vec![
                    self.field(t, "Code of the invitation", &self.fields.invite),
                    self.field(t, "Name of this device", &self.fields.device),
                ];
                if *pass { body.push(pass_field()) }
                if !offers.is_empty() {
                    body.push(dim("Your account is in these folders already. This computer needs no new invitation for them:"));
                }
                body.extend(offers.iter().enumerate().map(|(i, o)| {
                    let vault = text(o, "vault").to_string();
                    line(t).child(two(t, format!("Shared folder {}", vault.get(..8).unwrap_or("")), role_words(text(o, "role")).into()))
                        .child(button(t, ("offer", i), "Join", Kind::Plain, !busy, cx.listener(move |this, _, _, cx| this.join_share(Some(vault.clone()), cx)))).into_any_element()
                }));
                ("Join a shared folder".into(), body, vec![ok(if busy { "Joining…" } else { "Join" }, cx)], "Cancel")
            }
            Modal::ShareState { vault } => {
                let f = self.share(vault).cloned().unwrap_or_default();
                let name = self.name_of_share(vault);
                let forget = |cx: &mut Context<Self>| {
                    let request = json!({"op": "share-forget", "vault": vault});
                    button(t, "forget-share", "Take it off the list", Kind::Plain, !busy, cx.listener(move |this, _, _, cx| this.change_in(request.clone(), "The folder is off the list.", cx))).into_any_element()
                };
                match text(&f, "state") {
                    "here" if f["locked"] != true => {
                        let v = vault.clone();
                        (name, vec![p("This computer is in the folder now.")], vec![button(t, "modal-ok", "Open it", Kind::Primary, true, cx.listener(move |this, _, _, cx| {
                            this.dialogs.dismiss();
                            this.choose_vault(Some(v.clone()), cx)
                        })).into_any_element()], "Close")
                    }
                    "here" => (name, vec![p(self.whole["sharedProblem"].as_str().unwrap_or("It is being opened."))], vec![], "Close"),
                    "joining" => {
                        let code = text(&f, "fingerprint").to_string();
                        (name, vec![
                            p("Tell this code to the person who invited you, on the phone or face to face. They type it into their drive to approve this computer."),
                            code_box("share-code", &code),
                            dim(&format!("The code proves that nobody put another key in between. The request ends {}. You can close this and go on.", ui::when(f["expiresAt"].as_i64().unwrap_or(0)))),
                        ], vec![forget(cx), copy(code, cx)], "Close")
                    }
                    "removed" => (name, vec![p("You no longer have access to this folder. Its keys and cached data are gone from this computer; files that you downloaded stay.")], vec![forget(cx)], "Close"),
                    _ => {
                        let v = vault.clone();
                        let why = f["problem"].as_str().unwrap_or("The request to join ended.");
                        (name, vec![p(&ui::sentence(why))], vec![forget(cx), button(t, "modal-ok", "Ask again", Kind::Primary, !busy, cx.listener(move |this, _, _, cx| this.join_share(Some(v.clone()), cx))).into_any_element()], "Close")
                    }
                }
            }
            Modal::Invite { role } => {
                let mut body = vec![self.field(t, "Name of the person, as you know them", &self.fields.name)];
                body.extend(ROLES.iter().enumerate().map(|(i, (word, label, about))| {
                    let on = role == word;
                    option(t, ("role", i), format!("{label}. {about}"), on, false).px(em(8.)).py(em(6.)).cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(dialogs::Open { modal: Modal::Invite { role }, .. }) = this.dialogs.open_mut() { *role = word }
                            cx.notify();
                        }))
                        .child(div().size(em(16.)).flex_none().when(on, |d| d.child(icon("check", t.accent)))).child(two(t, label.to_string(), about.to_string())).into_any_element()
                }));
                body.push(dim("The service learns the role, but not the name. Everybody in the folder sees the name."));
                ("Invite a person".into(), body, vec![ok(if busy { "Inviting…" } else { "Make the invitation" }, cx)], "Cancel")
            }
            Modal::Invited { name, code, service, expires } => (format!("The invitation for {name}"), vec![
                p(&format!("Give this code to {name} yourself. They sign in at {service} and choose to join a shared folder.")),
                code_box("invitation", code),
                dim(&format!("It works once, until {}, and alone it opens nothing: their device then shows a second code, which they tell you and you type under Devices. Nobody can show this code again.", ui::when(*expires))),
            ], vec![copy(code.clone(), cx)], "Close"),
            Modal::Sure(s) => {
                let s = s.clone();
                (s.title.clone(), s.lines.iter().enumerate().map(|(i, l)| if i == 0 { p(l) } else { dim(l) }).collect(), vec![
                    button(t, "modal-ok", if busy { "Working…" } else { s.yes }, Kind::Danger, !busy, cx.listener(move |this, _, _, cx| {
                        this.change_in(s.request.clone(), s.done.clone(), cx)
                    })).into_any_element()], "Cancel")
            }
            Modal::Told { vault, .. } => {
                let v = vault.clone();
                (format!("Before you add to {}", self.name_of_share(vault)), vec![p(TELL)], vec![button(t, "modal-ok", "I know it, upload", Kind::Primary, !busy, cx.listener(move |this, _, _, cx| this.told(v.clone(), cx))).into_any_element()], "Cancel")
            }
            Modal::ToVault { ids, to, copy } => {
                let copy = *copy;
                let may_move = self.can_write();
                let mut body: Vec<El> = to.iter().enumerate().map(|(i, (vault, name))| {
                    let request = json!({"op": "share-move", "from": self.shared, "to": vault, "items": ids, "copy": copy});
                    line(t).child(two(t, name.clone(), if vault.is_some() { "Shared folder" } else { "Only you" }.into()))
                        .child(button(t, ("to-vault", i), if copy { "Copy there" } else { "Move there" }, Kind::Plain, !busy, cx.listener(move |this, _, _, cx| {
                            this.dialogs.dismiss();
                            this.look_at_move(request.clone(), true, cx);
                            cx.notify();
                        }))).into_any_element()
                }).collect();
                if may_move {
                    body.push(ui::check(t, "copy", "Leave them here too", copy, cx.listener(|this, _, _, cx| {
                        if let Some(dialogs::Open { modal: Modal::ToVault { copy, .. }, .. }) = this.dialogs.open_mut() { *copy = !*copy }
                        cx.notify();
                    })).into_any_element());
                }
                body.push(dim("Next you see who gains access. Nothing moves before that."));
                (format!("Where should {} go?", ui::plural(ids.len(), "item")), body, vec![], "Cancel")
            }
            Modal::Audience { request, plan } => {
                let what = ui::plural(plan["files"].as_u64().unwrap_or(0) as usize, "file");
                let copy = plan["copy"] == true;
                let mut body = vec![p(&format!("{what}, {}, to {}.", ui::size(plan["bytes"].as_u64().unwrap_or(0)), plan["destination"].as_str().unwrap_or("the other vault")))];
                let gains = plan["gains"].as_array().cloned().unwrap_or_default();
                body.push(if gains.is_empty() { p("Nobody else gains access.") } else { div().font_weight(FontWeight::SEMIBOLD).child("These people gain access:").into_any_element() });
                body.extend(gains.iter().map(|g| line(t).child(two(t, text(g, "name").into(), role_of(text(g, "role")).into())).into_any_element()));
                let untold = self.untold(request["to"].as_str());
                if untold { body.push(p(TELL)) }
                body.push(dim(text(plan, "note")));
                let words = match (busy, untold, copy) { (true, ..) => "Starting…", (_, true, _) => "I know it, go on", (_, _, true) => "Copy", _ => "Move" };
                (if copy { "Copy to another vault?" } else { "Move to another vault?" }.into(), body, vec![button(t, "modal-ok", words, Kind::Primary, !busy, cx.listener(|this, _, _, cx| this.start_move(cx))).into_any_element()], "Cancel")
            }
            _ => return None,
        })
    }
}
