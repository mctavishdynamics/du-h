//! An old vault, opened with its recovery kit and its storage: a look at
//! what it holds, its restore into a folder, and its way into a new vault
//! with all versions. The daemon does the work and keeps the state; this
//! page only shows it, so it can be closed at any moment.

use super::*;

/// What the window knows of it. What a person typed is in the fields.
#[derive(Default)]
pub(super) struct Old {
    /// Its page shows, in place of the settings or of the setup.
    pub open: bool,
    /// The kit and the storage are asked for, whatever the daemon has.
    form: bool,
    /// The kit has a passphrase.
    protected: bool,
    /// Copies of the storage beside the one in the fields.
    more: Vec<Value>,
    /// The end of a split history that was chosen.
    branch: Option<String>,
    busy: bool,
    /// The same vault is looked at again, with another folder or choice: the
    /// page stays as it is meanwhile.
    again: bool,
    error: String,
    /// What the daemon said last, or nothing.
    restore: Value,
    pub import: Value,
    /// The states that these answers belong to.
    seen: (Value, Value),
    /// This window saw the import at work, so it says how it ended.
    watched: bool,
}

/// The daemon works, so that the numbers change.
fn moving(state: &str) -> bool {
    matches!(state, "reading" | "restoring" | "importing" | "waitingForStorage" | "waitingForNetwork" | "waitingForVault")
}

/// It began and is not over.
fn active(state: &str) -> bool {
    !matches!(state, "" | "complete" | "canceled")
}

/// The names that show; the rest can be copied.
const NAMES: usize = 200;

fn count(v: &Value, key: &str) -> usize {
    v[key].as_u64().unwrap_or(0) as usize
}

fn bytes(v: &Value, key: &str) -> u64 {
    v[key].as_u64().unwrap_or(0)
}

/// Reads the pages after the first one, so that no name is missing.
fn whole(paths: &Paths, first: Reply, op: &str, from: &str, lists: &[(&str, &str)]) -> Option<Value> {
    let mut all = match first {
        Ok(v) => v,
        // There was none. Any other refusal says nothing about it.
        Err(e) if e.contains("nothing was") => return Some(Value::Null),
        Err(_) => return None,
    };
    loop {
        let have = |l: &str| all[l].as_array().map_or(0, Vec::len);
        let Some(at) = lists.iter().filter(|(l, n)| have(l) < count(&all, n)).map(|(l, _)| have(l)).min() else { return Some(all) };
        let Ok(next) = ipc::call(paths, json!({"op": op, from: at})) else { return Some(all) };
        let mut grew = false;
        for (l, _) in lists {
            let have = all[*l].as_array().map_or(0, Vec::len);
            // The daemon gives every list from the same place on.
            let more = next[*l].as_array().into_iter().flatten().skip(have.saturating_sub(at)).cloned().collect::<Vec<_>>();
            if let Some(list) = all[*l].as_array_mut() {
                grew |= !more.is_empty();
                list.extend(more);
            }
        }
        if !grew {
            return Some(all);
        }
    }
}

/// The guide for the owner names this entry with the same words.
pub(super) const LOST: &str = "I lost all my devices";

impl Drive {
    // -- the state ------------------------------------------------------------------

    fn restore_state(&self) -> &str {
        text(&self.old.restore, "state")
    }

    fn import_state(&self) -> &str {
        text(&self.old.import, "state")
    }

    /// Reads both states while the page shows or something moves. Called
    /// with every look at the daemon.
    pub(super) fn follow_old(&mut self, cx: &mut Context<Self>) {
        let now = (self.status["restore"].clone(), self.status["import"].clone());
        let importing = moving(text(&self.status, "import")) && self.phase == Phase::Open;
        let works = moving(text(&self.status, "restore")) || moving(text(&self.status, "import"));
        if importing || self.old.open && works || (self.old.open || self.old.watched) && self.old.seen != now {
            self.old.watched |= importing;
            self.old.seen = now;
            self.load_old(cx);
        }
    }

    fn load_old(&mut self, cx: &mut Context<Self>) {
        let ticket = self.requests.ticket(Some(Reading::Old));
        let paths = self.paths.clone();
        let answer = self.call(json!({"op": "restore-status"}), move |r| {
            let restore = whole(&paths, r, "restore-status", "from", &[("problems", "problemCount"), ("notRestored", "notRestoredCount")]);
            let import = ipc::call(&paths, json!({"op": "import-status"}));
            (restore, whole(&paths, import, "import-status", "problemsFrom", &[("problems", "problemCount")]))
        });
        cx.spawn(async move |this, cx| {
            let Ok((restore, import)) = answer.await else { return };
            this.update(cx, |this, cx| {
                if !this.requests.accept(ticket) {
                    return;
                }
                let restore = restore.unwrap_or_else(|| this.old.restore.clone());
                let import = import.unwrap_or_else(|| this.old.import.clone());
                let reads = [&restore, &import].iter().any(|v| v["state"] == "reading");
                this.old.again &= restore["state"] == "reading";
                if reads && this.old.open {
                    // A small vault is open at once; nobody waits a second.
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(200)).await;
                        this.update(cx, |this, cx| if this.old.open { this.load_old(cx) }).ok();
                    })
                    .detach();
                }
                if (&this.old.restore, &this.old.import) == (&restore, &import) {
                    return;
                }
                if this.old.restore.is_null() {
                    // A window that was opened later shows the folder too.
                    let to = text(&restore, "destination").to_string();
                    this.fields.old_to.update(cx, |f, cx| if f.text().is_empty() && !to.is_empty() { f.set(&to, None, cx) });
                }
                let done = import["state"] == "complete" && moving(this.import_state());
                (this.old.restore, this.old.import) = (restore, import);
                if done && this.phase == Phase::Open {
                    this.load(cx);
                    if count(&this.old.import, "problemCount") == 0 {
                        this.say("The old vault is here, with all its versions.", cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the page: at what goes on, or else at its questions.
    pub(super) fn open_old(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // What ended shows once more, also in a window that was not there.
        // The last answer can be newer than the last look at the status.
        let there = |s: &str| !matches!(s, "" | "canceled");
        let states = [text(&self.status, "restore"), text(&self.status, "import"), self.restore_state(), self.import_state()];
        let any = states.into_iter().any(there);
        self.old.form = !any;
        self.old.open = true;
        self.old.error.clear();
        if self.old.form {
            let to = self.fields.old_kit.read(cx).focus_handle_of();
            window.focus(&to, cx);
        }
        self.load_old(cx);
        cx.notify();
    }

    pub(super) fn close_old(&mut self, cx: &mut Context<Self>) {
        self.old.open = false;
        self.old.error.clear();
        // The bar over the page has nothing more to say.
        self.old.watched &= moving(self.import_state());
        self.refocus = true;
        cx.notify();
    }

    // -- the requests ---------------------------------------------------------------

    /// One request after another, where the first may fail: it gives up what
    /// is not wanted any more.
    fn old_ask(&mut self, first: Option<&'static str>, request: Value, cx: &mut Context<Self>, then: impl FnOnce(&mut Self) + 'static) {
        self.old.busy = true;
        self.old.error.clear();
        let go = move |this: &mut Self, cx: &mut Context<Self>| {
            this.ask(request, cx, move |this, r, cx| {
                this.old.busy = false;
                match r {
                    Ok(_) => then(this),
                    Err(e) if e == kit::PROTECTED => {
                        this.old.error = if this.old.protected { "Type the passphrase of the kit." } else { "This kit has a passphrase. Type it and go on." }.into();
                        this.old.protected = true;
                    }
                    Err(e) => this.old.error = ui::sentence(&e),
                }
                this.load_old(cx);
            });
        };
        match first {
            Some(op) => self.ask(json!({"op": op}), cx, move |this, _, cx| go(this, cx)),
            None => go(self, cx),
        }
        cx.notify();
    }

    fn old_text(&self, f: &Entity<TextInput>, cx: &App) -> String {
        f.read(cx).text().trim().to_string()
    }

    fn old_bucket(&self, cx: &App) -> bool {
        self.old_text(&self.fields.old_source, cx).starts_with("s3://")
    }

    /// The storage in the fields, or why it is not enough.
    fn typed_source(&self, cx: &App) -> Result<Value, &'static str> {
        let f = &self.fields;
        let get = |f| self.old_text(f, cx);
        let source = get(&f.old_source);
        if source.is_empty() {
            return Err("Say where the storage of the vault is.");
        }
        let mut one = json!({"source": source});
        if self.old_bucket(cx) {
            let all = [("endpoint", get(&f.old_endpoint)), ("region", get(&f.old_region)), ("accessKey", get(&f.old_access)), ("secretKey", get(&f.old_secret))];
            if all[0].1.is_empty() {
                return Err("Enter the address of the storage.");
            }
            if all[2].1.is_empty() || all[3].1.is_empty() {
                return Err("Enter the access key and the secret key.");
            }
            for (k, v) in all.into_iter().filter(|x| !x.1.is_empty()) {
                one[k] = json!(v);
            }
        }
        Ok(one)
    }

    fn all_sources(&self, cx: &App) -> Result<Vec<Value>, &'static str> {
        // The one in the fields may stay empty beside others.
        if !self.old.more.is_empty() && self.old_text(&self.fields.old_source, cx).is_empty() {
            return Ok(self.old.more.clone());
        }
        Ok(self.old.more.iter().cloned().chain([self.typed_source(cx)?]).collect())
    }

    /// The kit, the storage and the choices, as both operations take them.
    fn old_request(&self, op: &str, cx: &App) -> Result<Value, &'static str> {
        let kit = self.old_text(&self.fields.old_kit, cx);
        if kit.is_empty() {
            return Err("Choose the file of the recovery kit.");
        }
        let mut request = json!({"op": op, "kit": kit, "sources": self.all_sources(cx)?, "check": true});
        self.with_passphrase(&mut request, cx);
        if let Some(b) = &self.old.branch {
            request["branch"] = json!(b);
        }
        Ok(request)
    }

    fn with_passphrase(&self, request: &mut Value, cx: &App) {
        let pass = self.fields.old_pass.read(cx).text();
        if !pass.is_empty() {
            request["passphrase"] = json!(pass);
        }
    }

    /// Looks at what is there. Nothing is written.
    fn look_at_old(&mut self, cx: &mut Context<Self>) {
        self.old.branch = None;
        let request = match self.old_request("restore-recovered", cx) {
            Ok(r) => r,
            Err(why) => return self.old_refuses(why, cx),
        };
        let first = active(self.restore_state()).then_some("restore-cancel");
        self.old_ask(first, request, cx, |this| this.old.form = false);
    }

    fn old_refuses(&mut self, why: &str, cx: &mut Context<Self>) {
        self.old.error = why.into();
        cx.notify();
    }

    /// Lets the restore go on, or looks again with `check`.
    fn restore_on(&mut self, mut request: Value, cx: &mut Context<Self>) {
        request["op"] = json!("restore-resume");
        self.old.again = request["check"] == true && self.restore_state() == "checked";
        self.with_passphrase(&mut request, cx);
        self.old_ask(None, request, cx, |_| {});
    }

    /// The main button beside the folder: first a look at it, then the
    /// restore into it.
    fn restore_here(&mut self, anyway: bool, cx: &mut Context<Self>) {
        let to = self.old_text(&self.fields.old_to, cx);
        if to.is_empty() {
            return self.old_refuses("Choose the folder first.", cx);
        }
        let known = self.folder_known(cx);
        let mut request = json!({"destination": to, "check": !known});
        if anyway {
            request["ignoreSpace"] = json!(true);
        }
        self.restore_on(request, cx);
    }

    /// The daemon has looked at the folder that is in the field.
    fn folder_known(&self, cx: &App) -> bool {
        let to = self.old_text(&self.fields.old_to, cx);
        !to.is_empty() && text(&self.old.restore, "destination") == to
    }

    /// The import begins with a look too. It takes the place of the restore,
    /// which has written nothing yet.
    fn look_for_import(&mut self, cx: &mut Context<Self>) {
        match self.old_request("import-recovered", cx) {
            Ok(request) => {
                let first = active(self.restore_state()).then_some("restore-cancel");
                self.old_ask(first, request, cx, |_| {})
            }
            // A window that was opened later never had the kit and the keys.
            Err(_) => self.old_again("Give the kit and the storage once more.", cx),
        }
    }

    /// Back to the questions, filled with what the daemon knows.
    fn old_again(&mut self, why: &str, cx: &mut Context<Self>) {
        let known = if active(self.import_state()) { &self.old.import } else { &self.old.restore }.clone();
        let f = self.fields.clone();
        let fill = |f: &Entity<TextInput>, v: &str, cx: &mut Context<Self>| f.update(cx, |f, cx| if f.text().is_empty() && !v.is_empty() { f.set(v, None, cx) });
        fill(&f.old_kit, text(&known, "kit"), cx);
        if let Some(s) = known["sources"].as_array().and_then(|l| l.first()) {
            fill(&f.old_source, text(s, "source"), cx);
            fill(&f.old_endpoint, text(s, "endpoint"), cx);
            fill(&f.old_region, text(s, "region"), cx);
        }
        self.old.protected |= known["kitProtected"] == true;
        self.old.form = true;
        self.old_refuses(why, cx);
    }

    /// The keys of a bucket again, which the daemon never writes down.
    fn sources_with_keys(&self, known: &Value, cx: &App) -> Result<Value, &'static str> {
        let (access, secret) = (self.old_text(&self.fields.old_access, cx), self.old_text(&self.fields.old_secret, cx));
        if access.is_empty() || secret.is_empty() {
            return Err("Enter the access key and the secret key.");
        }
        let one = |s: &Value| {
            let mut s = s.clone();
            if text(&s, "source").starts_with("s3://") {
                (s["accessKey"], s["secretKey"]) = (json!(access), json!(secret));
            }
            s
        };
        Ok(known["sources"].as_array().into_iter().flatten().map(one).collect())
    }

    /// Goes on with what was missing.
    fn old_answer(&mut self, op: &'static str, cx: &mut Context<Self>) {
        let known = if op == "import-resume" { &self.old.import } else { &self.old.restore };
        let mut request = json!({"op": op});
        if known["state"] == "needsKeys" {
            match self.sources_with_keys(known, cx) {
                Ok(s) => request["sources"] = s,
                Err(why) => return self.old_refuses(why, cx),
            }
        }
        self.with_passphrase(&mut request, cx);
        self.old_ask(None, request, cx, |_| {});
    }

    /// Adds the storage in the fields to the list, for a second copy that
    /// has what the first one lacks.
    fn another_copy(&mut self, cx: &mut Context<Self>) {
        match self.typed_source(cx) {
            Ok(s) => {
                self.old.more.push(s);
                self.old.error.clear();
                for f in [&self.fields.old_source, &self.fields.old_endpoint, &self.fields.old_region, &self.fields.old_access, &self.fields.old_secret] {
                    f.update(cx, |f, cx| f.clear(cx));
                }
                cx.notify();
            }
            Err(why) => self.old_refuses(why, cx),
        }
    }

    /// An incomplete restore goes on with one more copy.
    fn with_another_copy(&mut self, cx: &mut Context<Self>) {
        let typed = match self.typed_source(cx) {
            Ok(s) => s,
            Err(why) => return self.old_refuses(why, cx),
        };
        // The keys of the first ones are only here, if anywhere.
        let mut all = self.old.more.clone();
        if all.is_empty() {
            all = self.old.restore["sources"].as_array().cloned().unwrap_or_default();
        }
        all.push(typed);
        self.old.more = all.clone();
        self.restore_on(json!({"sources": all}), cx);
    }

    fn choose_old(&mut self, folder: bool, to: Entity<TextInput>, words: &'static str, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: !folder, directories: folder, multiple: false, prompt: Some(words.into()) });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(p))) if this.old.open => {
                    to.update(cx, |f, cx| f.set(&p[0].display().to_string(), None, cx));
                    // The room at the folder shows at once.
                    if to == this.fields.old_to {
                        this.restore_here(false, cx);
                    }
                    cx.notify();
                }
                Ok(Err(e)) => this.old_refuses(&format!("The file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Enter in one of the fields: on to the next empty one, then the main
    /// button.
    pub(super) fn old_enter(&mut self, at: &Entity<TextInput>, window: &mut Window, cx: &mut Context<Self>) {
        if self.old.busy {
            return;
        }
        let f = self.fields.clone();
        if *at == f.old_to {
            return self.restore_here(false, cx);
        }
        if self.old.form {
            let mut all = vec![&f.old_kit];
            if self.old.protected {
                all.push(&f.old_pass);
            }
            all.push(&f.old_source);
            if self.old_bucket(cx) {
                all.extend([&f.old_endpoint, &f.old_access, &f.old_secret]);
            }
            match all.into_iter().find(|f| f.read(cx).text().trim().is_empty()) {
                Some(next) if next != at => {
                    let to = next.read(cx).focus_handle_of();
                    window.focus(&to, cx);
                }
                Some(_) => {}
                None => self.look_at_old(cx),
            }
            return;
        }
        match (self.import_state(), self.restore_state()) {
            ("needsPassphrase" | "needsKeys", _) => self.old_answer("import-resume", cx),
            (_, "needsPassphrase" | "needsKeys") => self.old_answer("restore-resume", cx),
            _ if self.old.protected && active(self.import_state()) => self.old_answer("import-resume", cx),
            _ => {}
        }
    }

    // -- what shows elsewhere -------------------------------------------------------

    /// The way to the page from the setup, or what goes on there.
    pub(super) fn old_line(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let (restore, import) = (text(&self.status, "restore"), text(&self.status, "import"));
        let (title, words, label) = if import == "waitingForVault" {
            ("The old vault waits", "Create the new vault. The files then come in by themselves, with all their versions.", "Look at it")
        } else if active(import) {
            ("The old vault comes in", "The import goes on, or waits for you.", "Look at it")
        } else if active(restore) {
            ("A restore from a kit", if moving(restore) { "It goes on." } else { "It waits for you." }, "Look at it")
        } else {
            (LOST, "The recovery kit and the storage of the vault bring your files back, without the service.", "Use the kit")
        };
        line(t).border_b_0().child(two(t, title.into(), words.into()))
            .child(button(t, "old", label, Kind::Plain, true, cx.listener(|this, _, w, cx| this.open_old(w, cx)))).into_any_element()
    }

    /// The bar over the pages of the new vault while the old one comes in.
    pub(super) fn import_bar(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let v = &self.old.import;
        let state = text(v, "state");
        let missing = count(v, "problemCount");
        if self.old.open || !self.old.watched && !active(text(&self.status, "import")) {
            return None;
        }
        let (asks, words) = match state {
            "importing" | "reading" => (false, format!("The old vault comes in: {}.", self.import_words())),
            "paused" => (false, "The import of the old vault is paused.".into()),
            "waitingForNetwork" => (false, "The import waits for the storage or the service, and tries again by itself.".into()),
            "complete" if missing > 0 => (true, format!("The old vault is here, but {} did not come.", ui::plural(missing, "version"))),
            "needsPassphrase" | "needsKeys" | "blocked" | "checked" => (true, "The import of the old vault waits for you.".into()),
            _ => return None,
        };
        let color = if asks { t.pending } else { t.text_2 };
        Some(map::spot(div().id("import-bar"), "import-bar", words.clone()).role(Role::Status).aria_label(words.clone()).flex().items_center().gap(em(10.)).px(em(16.)).py(em(8.)).bg(if asks { t.pending.opacity(0.12) } else { t.surface }).border_b_1().border_color(t.border)
            .child(icon(if asks { "warn" } else { "vault" }, color)).child(div().flex_1().min_w(em(0.)).child(words))
            .child(button(t, "see-import", "Look at it", Kind::Plain, true, cx.listener(|this, _, w, cx| {
                this.go(View::Settings, cx);
                this.open_old(w, cx);
                this.old.form = false;
            }))).into_any_element())
    }

    fn import_words(&self) -> String {
        let v = &self.old.import;
        format!("{} of {}, {} of {}", count(v, "versionsDone"), ui::plural(count(v, "versions"), "version"), ui::size(bytes(v, "bytesDone")), ui::size(bytes(v, "bytes")))
    }

    // -- the page -------------------------------------------------------------------

    pub(super) fn old_body(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let mut body = if self.old.form {
            self.old_form(t, cx)
        } else if active(self.import_state()) && self.import_state() != "locked" {
            self.import_part(t, cx)
        } else if !matches!(self.restore_state(), "" | "canceled") {
            // An import begins only after its look is given up, so a restore
            // that is there is newer than an import that ended.
            self.restore_part(t, cx)
        } else if self.import_state() == "complete" {
            self.import_part(t, cx)
        } else {
            self.old_form(t, cx)
        };
        if !self.old.error.is_empty() {
            let why = self.old.error.clone();
            body.push(map::spot(div().id("old-error"), "old-error", why.clone()).role(Role::Alert).aria_label(why.clone()).text_color(t.failure).child(why).into_any_element());
        }
        body
    }

    fn dim(&self, t: Theme, s: impl Into<String>) -> El {
        div().text_color(t.text_2).child(s.into()).into_any_element()
    }

    /// A field with a button that fills it from a file dialog.
    fn old_place(&self, t: Theme, label: &str, f: &Entity<TextInput>, (id, choose, words): (&'static str, &'static str, &'static str), cx: &mut Context<Self>) -> El {
        let to = f.clone();
        let folder = *f != self.fields.old_kit;
        let filled = if f.read(cx).text().is_empty() { "" } else { "filled" };
        row().items_end().child(map::spot(div().id((id, 0usize)), (id, 0usize), filled).flex_1().min_w(em(240.)).child(self.field(t, label, f)))
            .child(button(t, id, choose, Kind::Plain, !self.old.busy, cx.listener(move |this, _, _, cx| this.choose_old(folder, to.clone(), words, cx))))
            .into_any_element()
    }

    /// Where a copy of the storage is, and the keys of a bucket.
    fn old_storage(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let f = &self.fields;
        let mut body = vec![self.old_place(t, "Storage of the vault", &f.old_source, ("choose-storage", "Choose a folder", "Use this folder"), cx), self.dim(t, "A folder, or a bucket as s3://bucket/prefix.")];
        if self.old_bucket(cx) {
            body.extend([
                self.field(t, "Address of the storage", &f.old_endpoint),
                self.field(t, "Region", &f.old_region),
                self.field(t, "Access key", &f.old_access),
                self.field(t, "Secret key", &f.old_secret),
                self.dim(t, "Give a key that can only read. It stays in memory and is never written to this computer."),
            ]);
        }
        body
    }

    fn old_form(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let f = &self.fields;
        let busy = self.old.busy;
        let mut body = vec![
            self.dim(t, "The recovery kit and the storage of the vault are enough to bring your files back. No account, no service and no other device is needed."),
            self.old_place(t, "Recovery kit", &f.old_kit, ("choose-old-kit", "Choose the file", "Use this kit"), cx),
        ];
        if self.old.protected {
            body.push(self.field(t, "Passphrase of the kit", &f.old_pass));
        }
        for (i, s) in self.old.more.iter().enumerate() {
            body.push(line(t).child(div().flex_1().min_w(em(0.)).truncate().child(text(s, "source").to_string()))
                .child(button(t, ("drop-copy", i), "Remove", Kind::Plain, !busy, cx.listener(move |this, _, _, cx| {
                    if i < this.old.more.len() {
                        this.old.more.remove(i);
                    }
                    cx.notify();
                }))).into_any_element());
        }
        body.extend(self.old_storage(t, cx));
        body.push(row().child(button(t, "more-storage", "Add another copy of it", Kind::Quiet, !busy, cx.listener(|this, _, _, cx| this.another_copy(cx))).px(em(0.))).into_any_element());
        body.push(self.dim(t, "The first step only looks at what is there and writes nothing."));
        body.push(row()
            .child(button(t, "look", if busy { "Opening…" } else { "Look at it" }, Kind::Primary, !busy, cx.listener(|this, _, _, cx| this.look_at_old(cx))))
            .child(self.old_back(t, "Back", cx)).into_any_element());
        body
    }

    fn old_back(&self, t: Theme, label: &'static str, cx: &mut Context<Self>) -> El {
        button(t, "old-back", label, Kind::Plain, true, cx.listener(|this, _, _, cx| this.close_old(cx))).into_any_element()
    }

    /// What the old vault holds, and how fresh that is.
    fn old_holds(&self, t: Theme, v: &Value) -> Vec<El> {
        let h = &v["holds"];
        if h.is_null() {
            return Vec::new();
        }
        let n = |k: &str| count(h, k);
        let trash = n("trashLeft");
        let mut list = Vec::new();
        if h["files"].is_u64() {
            list.push(("Files", format!("{} in {}", ui::plural(n("files"), "file"), ui::plural(n("folders"), "folder"))));
            list.push(("With versions", format!("{}, {}", ui::plural(n("versions"), "version"), ui::size(bytes(h, "bytes")))));
        }
        if let Some(at) = h["at"].as_i64() {
            list.push(("Last change", format!("{}, revision {}", ui::when(at), h["revision"])));
        }
        if trash > 0 {
            list.push(("In the trash", format!("{}, left out", ui::plural(trash, "item"))));
        }
        list.push(("Vault", text(h, "vault").chars().take(12).collect()));
        let mut body = vec![facts(t, list).into_any_element()];
        if let Some(f) = h["freshness"].as_str().filter(|f| !f.is_empty()) {
            body.push(self.dim(t, ui::sentence(f)));
            if f.contains("unverified") {
                body.push(self.dim(t, "This is the newest state in this storage. Nothing here can prove that there was no newer one."));
            }
        }
        body
    }

    /// What the reader found out, in its own words.
    fn old_findings(&self, v: &Value) -> Vec<El> {
        v["problems"].as_array().into_iter().flatten().filter_map(|p| p["reason"].as_str()).map(|why| div().child(ui::sentence(why)).into_any_element()).collect()
    }

    /// How far it is, as a bar and in words.
    fn old_progress(&self, t: Theme, words: String, v: &Value) -> El {
        let (done, all) = (bytes(v, "bytesDone"), bytes(v, "bytes"));
        let part = if all == 0 { 0. } else { (done as f64 / all as f64).min(1.) };
        let speed = v["bytesPerSecond"].as_u64().filter(|s| *s > 0);
        let words = match speed {
            Some(s) => format!("{words}. {} per second, {}", ui::size(s), ui::lasts(all.saturating_sub(done) / s)),
            None => words,
        };
        map::spot(div().id("old-progress"), "old-progress", words.clone()).role(Role::ProgressIndicator).aria_label(words.clone()).aria_numeric_value((part * 100.).round()).aria_min_numeric_value(0.).aria_max_numeric_value(100.)
            .flex().flex_col().gap(em(6.))
            .child(div().w_full().h(em(6.)).rounded(em(3.)).bg(t.press()).child(div().h_full().rounded(em(3.)).bg(t.accent).w(gpui::relative(part as f32))))
            .child(div().text_color(t.text_2).child(words)).into_any_element()
    }

    /// What is asked for when the daemon was started anew or locked.
    fn old_missing(&self, t: Theme, state: &str, op: &'static str, cancel: El, cx: &mut Context<Self>) -> Vec<El> {
        let f = &self.fields;
        let mut body = if state == "needsKeys" {
            vec![
                self.dim(t, "The keys of the bucket are never written to this computer. Give them again to go on."),
                self.field(t, "Access key", &f.old_access), self.field(t, "Secret key", &f.old_secret),
            ]
        } else {
            vec![self.dim(t, "The kit has a passphrase, which this computer does not keep. Type it to go on.")]
        };
        if state == "needsPassphrase" || self.old.protected {
            body.push(self.field(t, "Passphrase of the kit", &f.old_pass));
        }
        body.push(row().child(button(t, "old-answer", "Go on", Kind::Primary, !self.old.busy, cx.listener(move |this, _, _, cx| this.old_answer(op, cx)))).child(cancel).into_any_element());
        body
    }

    fn old_cancel(&self, t: Theme, id: &'static str, label: &'static str, op: &'static str, form: bool, cx: &mut Context<Self>) -> El {
        button(t, id, label, Kind::Plain, !self.old.busy, cx.listener(move |this, _, _, cx| {
            this.old_again("", cx);
            this.old_ask(None, json!({"op": op}), cx, move |this| this.old.form = form);
        })).into_any_element()
    }

    fn restore_part(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let v = &self.old.restore;
        let busy = self.old.busy;
        let state = text(v, "state").to_string();
        let to = text(v, "destination").to_string();
        let done = format!("{} of {}, {} of {}", count(v, "filesDone"), ui::plural(count(v, "files"), "file"), ui::size(bytes(v, "bytesDone")), ui::size(bytes(v, "bytes")));
        let say = |s: &str| self.dim(t, s);
        let simple = |id: &'static str, label: &'static str, kind: Kind, op: &'static str, cx: &mut Context<Self>| button(t, id, label, kind, !busy, cx.listener(move |this, _, _, cx| this.old_ask(None, json!({"op": op}), cx, |_| {}))).into_any_element();
        let give_up = |cx: &mut Context<Self>| self.old_cancel(t, "old-cancel", "Cancel", "restore-cancel", true, cx);
        match state.as_str() {
            "checked" => self.old_choice(t, cx),
            "reading" if self.old.again => self.old_choice(t, cx),
            "needsBranch" => {
                let mut body = vec![
                    heading("The history of this vault splits", 15.).into_any_element(),
                    div().child("Two devices went on without each other, or somebody changed the storage. Choose the end to look at; nothing is written yet.").into_any_element(),
                ];
                for (i, b) in v["branches"].as_array().into_iter().flatten().enumerate() {
                    let digest = text(b, "branch").to_string();
                    let first = format!("Revision {}, {}", b["revision"], b["at"].as_i64().map(ui::when).unwrap_or("at an unknown time".into()));
                    let second = format!("{}{}", digest.chars().take(12).collect::<String>(), b["from"].as_u64().map(|n| format!(", apart since revision {n}")).unwrap_or_default());
                    body.push(line(t).child(two(t, first, second)).child(button(t, ("branch", i), "Look at this one", Kind::Plain, !busy, cx.listener(move |this, _, _, cx| {
                        this.old.branch = Some(digest.clone());
                        this.restore_on(json!({"branch": digest, "check": true}), cx);
                    }))).into_any_element());
                }
                body.extend(self.old_findings(v));
                body.push(row().child(give_up(cx)).into_any_element());
                body
            }
            "restoring" | "paused" => vec![
                heading(if state == "paused" { "The restore is paused" } else { "Your files are being restored" }, 15.).into_any_element(),
                say(&format!("Into {to}")),
                self.old_progress(t, done, v),
                say("It goes on when you close this window. A file has its name only once it is whole."),
                row().child(if state == "paused" { simple("old-resume", "Go on", Kind::Primary, "restore-resume", cx) } else { simple("old-pause", "Pause", Kind::Plain, "restore-pause", cx) })
                    .child(give_up(cx)).child(self.old_back(t, "Close", cx)).into_any_element(),
            ],
            "waitingForStorage" => vec![
                heading("The storage does not answer", 15.).into_any_element(),
                div().child(ui::sentence(text(v, "reason"))).into_any_element(),
                say("The restore tries again by itself every minute."),
                row().child(simple("old-resume", "Try now", Kind::Plain, "restore-resume", cx)).child(give_up(cx)).into_any_element(),
            ],
            "needsPassphrase" | "needsKeys" => {
                let cancel = give_up(cx);
                self.old_missing(t, &state, "restore-resume", cancel, cx)
            }
            "blocked" => vec![
                heading("The restore stopped", 15.).into_any_element(),
                div().text_color(t.failure).child(ui::sentence(text(v, "reason"))).into_any_element(),
                row().when(!to.is_empty(), |d| d.child(simple("old-resume", "Try again", Kind::Primary, "restore-resume", cx)))
                    .child(self.old_cancel(t, "old-change", "Change what you gave", "restore-cancel", true, cx)).into_any_element(),
            ],
            "complete" | "incomplete" => self.restore_ended(t, v, cx),
            _ => vec![say("The old vault is being opened and verified. A large one takes some minutes."), row().child(give_up(cx)).child(self.old_back(t, "Close", cx)).into_any_element()],
        }
    }

    /// The look is done: what is there, and the two ways on.
    fn old_choice(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let v = &self.old.restore;
        let busy = self.old.busy || self.old.again;
        let mut body = vec![heading("This is what the kit opens", 15.).into_any_element()];
        body.extend(self.old_holds(t, v));
        let found = self.old_findings(v);
        if !found.is_empty() {
            body.push(heading("What the reader found out", 13.).into_any_element());
            body.extend(found);
        }
        body.push(section("Put the files into a folder").into_any_element());
        body.push(self.old_place(t, "A new or an empty folder", &self.fields.old_to, ("choose-to", "Choose a folder", "Restore here"), cx));
        for (id, key, label, on) in [("old-versions", "currentOnly", "Also the earlier versions of the files", v["currentOnly"] != true), ("old-trash", "includeTrash", "Also what is in the trash", v["includeTrash"] == true)] {
            body.push(ui::check(t, id, label, on, cx.listener(move |this, _, _, cx| {
                // The one asks to leave out and the other to take along.
                let next = if key == "currentOnly" { on } else { !on };
                if !this.old.busy && !this.old.again {
                    this.restore_on(json!({key: next, "check": true}), cx);
                }
            })).into_any_element());
        }
        let known = self.folder_known(cx);
        let need = bytes(v, "bytes");
        let free = v["free"].as_u64().filter(|_| known);
        let tight = free.is_some_and(|f| f < need);
        if let Some(f) = free {
            let words = format!("The files need {}; {} are free there.{}", ui::size(need), ui::size(f), if tight { " Choose another disk." } else { "" });
            body.push(map::spot(div().id("old-free"), "old-free", words.clone()).role(Role::Label).aria_label(words.clone()).text_color(if tight { t.failure } else { t.text_2 }).child(words).into_any_element());
        }
        let mut buttons = row().child(button(t, "restore-here", if known { "Restore here" } else { "Look at this folder" }, Kind::Primary, !busy && !tight, cx.listener(|this, _, _, cx| this.restore_here(false, cx))));
        if tight {
            buttons = buttons.child(button(t, "restore-anyway", "Restore anyway", Kind::Plain, !busy, cx.listener(|this, _, _, cx| this.restore_here(true, cx))));
        }
        body.push(buttons.into_any_element());
        body.push(section("Or bring it into a new vault").into_any_element());
        body.push(self.dim(t, "The files are then in a drive again, with all their versions and times. The new vault has new keys and a new kit, and has to be empty."));
        if self.old.protected && self.fields.old_pass.read(cx).text().is_empty() {
            body.push(self.field(t, "Passphrase of the kit", &self.fields.old_pass));
        }
        body.push(row().child(button(t, "bring", "Bring it into a new vault", Kind::Plain, !busy, cx.listener(|this, _, _, cx| this.look_for_import(cx)))).into_any_element());
        body.push(row().pt(em(12.)).child(self.old_cancel(t, "old-change", "Use another kit or storage", "restore-cancel", true, cx)).child(self.old_back(t, "Close", cx)).into_any_element());
        body
    }

    fn restore_ended(&self, t: Theme, v: &Value, cx: &mut Context<Self>) -> Vec<El> {
        let busy = self.old.busy;
        let to = text(v, "destination").to_string();
        let whole = v["state"] == "complete";
        let files = count(v, "filesDone");
        let title = match (whole, files) { (true, _) => "Everything is restored", (_, 0) => "Nothing was restored", _ => "Not everything was restored" };
        let mut body = vec![
            div().when(!whole, |d| d.text_color(t.failure)).child(heading(title, 15.)).into_any_element(),
            div().child(format!("{} with {} are in {to}.", ui::plural(files, "file"), ui::size(bytes(v, "bytesDone")))).into_any_element(),
        ];
        if v["currentOnly"] != true && count(&v["holds"], "versions") > count(&v["holds"], "files") {
            body.push(self.dim(t, "Each earlier version counts as a file of its own."));
        }
        body.extend(self.old_findings(v));
        let renamed = count(v, "renamed");
        if renamed > 0 {
            body.push(self.dim(t, format!("{} got another name, because this disk cannot hold the old one. The list is in the folder.", ui::plural(renamed, "file"))));
        }
        let trash = count(v, "trashLeft");
        if trash > 0 {
            body.push(self.dim(t, format!("{} in the trash {} left out.", ui::plural(trash, "item"), if trash == 1 { "was" } else { "were" })));
        }
        let show = PathBuf::from(&to);
        let mut buttons = row().child(button(t, "old-show", "Show the folder", Kind::Primary, true, cx.listener(move |this, _, _, cx| this.show_in_folder(show.clone(), cx))));
        if !whole {
            body.push(section("Another copy may have what is missing").into_any_element());
            body.extend(self.old_storage(t, cx));
            body.push(row()
                .child(button(t, "old-copy", "Go on with this copy too", Kind::Plain, !busy, cx.listener(|this, _, _, cx| this.with_another_copy(cx))))
                .child(button(t, "old-resume", "Try the same again", Kind::Plain, !busy, cx.listener(|this, _, _, cx| this.restore_on(json!({}), cx)))).into_any_element());
        }
        buttons = buttons.child(button(t, "old-new", "Use another kit", Kind::Plain, !busy, cx.listener(|this, _, _, cx| {
            this.old.form = true;
            cx.notify();
        }))).child(self.old_back(t, "Close", cx));
        body.push(buttons.pt(em(12.)).into_any_element());
        // Last, since the list can be long.
        body.extend(self.old_names(t, "Not restored", v["notRestored"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_string)).collect(), "copy-names", cx));
        body
    }

    /// Names that did not come along: enough to see, and all to copy.
    fn old_names(&self, t: Theme, title: &'static str, all: Vec<String>, id: &'static str, cx: &mut Context<Self>) -> Vec<El> {
        if all.is_empty() {
            return Vec::new();
        }
        let list = all.join("\n");
        let mut body = vec![row().pt(em(12.)).child(div().flex_1().child(heading(&format!("{title}: {}", all.len()), 13.)))
            .child(button(t, id, "Copy the list", Kind::Plain, true, cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(list.clone()));
                this.say("The list is copied.", cx);
            }))).into_any_element()];
        let more = all.len().saturating_sub(NAMES);
        body.push(div().flex().flex_col().gap(em(4.)).children(all.into_iter().take(NAMES).enumerate().map(|(i, n)| map::spot(div().id((id, i)), (id, i), n.clone()).role(Role::Label).aria_label(n.clone()).child(n))).into_any_element());
        if more > 0 {
            body.push(self.dim(t, format!("and {more} more")));
        }
        body
    }

    fn import_part(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let v = &self.old.import;
        let busy = self.old.busy;
        let state = text(v, "state").to_string();
        let say = |s: &str| self.dim(t, s);
        let simple = |id: &'static str, label: &'static str, kind: Kind, op: &'static str, cx: &mut Context<Self>| button(t, id, label, kind, !busy, cx.listener(move |this, _, _, cx| this.old_ask(None, json!({"op": op}), cx, |_| {}))).into_any_element();
        let give_up = |cx: &mut Context<Self>| self.old_cancel(t, "old-cancel", "Cancel", "import-cancel", true, cx);
        let vault = self.phase == Phase::Open;
        let mut body = match state.as_str() {
            "checked" => {
                let mut body = vec![heading("This comes into the new vault", 15.).into_any_element()];
                body.extend(self.old_holds(t, v));
                body.extend(v["holds"]["findings"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|f| div().child(ui::sentence(f)).into_any_element()));
                body.push(say(if vault { "It goes into the vault of this computer, which has to be empty." } else { "Next you create the new vault. The files come in as soon as it is there." }));
                body.push(row().child(simple("old-go", "Bring it in", Kind::Primary, "import-resume", cx)).child(give_up(cx)).into_any_element());
                body
            }
            "waitingForVault" => vec![
                heading("Now create the new vault", 15.).into_any_element(),
                say("The old vault is open and waits. It comes in by itself when the new vault is there. Keep this computer on until then."),
                row().child(button(t, "old-create", "Create the new vault", Kind::Primary, true, cx.listener(|this, _, w, cx| {
                    this.close_old(cx);
                    if !this.signing() {
                        this.begin(Setup::Create, w, cx);
                    }
                }))).child(give_up(cx)).into_any_element(),
            ],
            "importing" | "paused" | "waitingForNetwork" => vec![
                heading(match state.as_str() { "paused" => "The import is paused", "importing" => "The old vault comes in", _ => "The import waits" }, 15.).into_any_element(),
                self.old_progress(t, self.import_words(), v),
                say(&if state == "waitingForNetwork" { format!("{} It tries again by itself.", ui::sentence(text(v, "reason"))) } else { "It goes on when you close this window. You can use the new vault meanwhile.".into() }),
                row().child(if state == "importing" { simple("old-pause", "Pause", Kind::Plain, "import-pause", cx) } else { simple("old-resume", "Go on", Kind::Primary, "import-resume", cx) })
                    .child(give_up(cx)).child(self.old_back(t, "Close", cx)).into_any_element(),
            ],
            "needsPassphrase" | "needsKeys" => {
                let cancel = give_up(cx);
                self.old_missing(t, &state, "import-resume", cancel, cx)
            }
            "blocked" => vec![
                heading("The import stopped", 15.).into_any_element(),
                div().text_color(t.failure).child(ui::sentence(text(v, "reason"))).into_any_element(),
                row().child(simple("old-resume", "Try again", Kind::Primary, "import-resume", cx))
                    .child(self.old_cancel(t, "old-change", "Change what you gave", "import-cancel", true, cx)).into_any_element(),
            ],
            "complete" => vec![
                heading(if count(v, "problemCount") == 0 { "The old vault is here" } else { "The old vault is here, but not all of it" }, 15.).into_any_element(),
                div().child(format!("{} came in.", self.import_words())).into_any_element(),
                say("The old kit opens only the old vault. This vault has its own kit; test it under Settings."),
                row().child(button(t, "old-new", "Use another kit", Kind::Plain, !busy, cx.listener(|this, _, _, cx| {
                    this.old.form = true;
                    cx.notify();
                }))).child(self.old_back(t, "Close", cx)).into_any_element(),
            ],
            _ => vec![say("The old vault is being opened and verified. A large one takes some minutes."), row().child(give_up(cx)).child(self.old_back(t, "Close", cx)).into_any_element()],
        };
        // What people see first is what the vault lacks now.
        let name = |p: &Value| format!("{}, revision {}: {}", text(p, "path"), p["revision"], text(p, "reason"));
        let (now, before): (Vec<&Value>, Vec<&Value>) = v["problems"].as_array().into_iter().flatten().partition(|p| p["current"] == true);
        if !now.is_empty() {
            body.push(notice(t, "These files are here in an earlier state, or not at all", "Their newest version is missing or damaged in the old storage. Another copy of it may have them.", vec![]));
            body.extend(self.old_names(t, "Without their newest version", now.into_iter().map(name).collect(), "copy-now", cx));
        }
        body.extend(self.old_names(t, "Earlier versions left out", before.into_iter().map(name).collect(), "copy-before", cx));
        body
    }
}
