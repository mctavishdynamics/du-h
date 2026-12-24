//! What the window asks of the daemon, and what it does with the answers.

use futures_channel::oneshot;

use super::*;

impl Drive {
    /// One request on a thread of its own, so that a slow one holds up
    /// nothing else. `work` runs there too.
    pub(super) fn call<R: Send + 'static>(&self, request: Value, work: impl FnOnce(Reply) -> R + Send + 'static) -> oneshot::Receiver<R> {
        let paths = self.paths.clone();
        let (tx, rx) = oneshot::channel();
        // Without a thread the sender is dropped, which the caller sees.
        let _ = std::thread::Builder::new().name("daemon".into()).spawn(move || {
            let _ = tx.send(work(ipc::call(&paths, request)));
        });
        rx
    }

    fn send(
        &mut self,
        request: Value,
        ticket: Option<requests::Ticket>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static,
    ) {
        let answer = self.call(request, |r| r);
        cx.spawn(async move |this, cx| {
            let reply = answer.await.unwrap_or_else(|_| Err("this computer is out of threads".into()));
            this.update(cx, |this, cx| {
                if ticket.is_none_or(|t| this.requests.accept(t)) {
                    then(this, reply, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// A change or an action. Its answer does not count after a lock.
    pub(super) fn ask(&mut self, request: Value, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static) {
        let ticket = self.requests.ticket(None);
        self.send(request, Some(ticket), cx, then);
    }

    /// The few whose answer counts also when the window forgot the vault
    /// meanwhile. `then` must not put anything decrypted into the window.
    pub(super) fn ask_across(&mut self, request: Value, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static) {
        self.send(request, None, cx, then);
    }

    /// Reads something; an older answer never replaces a newer one.
    pub(super) fn read(&mut self, what: Reading, request: Value, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static) {
        let ticket = self.requests.ticket(Some(what));
        self.send(request, Some(ticket), cx, then);
    }

    /// Asks for the state and the jobs again and again, and for the history
    /// twice a minute, since other devices may change the vault.
    pub(super) fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let mut turn = 0u32;
            loop {
                let Ok((ticket, answer)) = this.update(cx, |t, _| {
                    let paths = t.paths.clone();
                    let ticket = t.requests.ticket(Some(Reading::Status));
                    (ticket, t.call(json!({"op": "status"}), move |s| (s, ipc::call(&paths, json!({"op": "jobs"})))))
                }) else {
                    return;
                };
                let answer = answer.await;
                let alive = this.update_in(cx, |this, window, cx| {
                    let Ok((status, jobs)) = answer else { return };
                    if !this.requests.accept(ticket) {
                        return;
                    }
                    this.absorb(status, jobs, window, cx);
                    if this.phase == Phase::Open && turn % 30 == 29 {
                        this.ask(json!({"op": "refresh"}), cx, |_, _, _| {});
                        this.load_evidence(cx);
                    }
                    let every = if this.view == View::Devices { 3 } else { 30 };
                    if this.phase == Phase::Open && this.owner() && turn % every == every - 1 {
                        this.load_pairings(cx);
                    }
                });
                if alive.is_err() {
                    return;
                }
                turn = turn.wrapping_add(1);
                cx.background_executor().timer(Duration::from_millis(1000)).await;
            }
        })
        .detach();
    }

    pub(super) fn absorb(&mut self, status: Reply, jobs: Reply, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.phase.clone();
        match status {
            Err(_) if self.moving.is_some_and(|at| at.elapsed() < Duration::from_secs(15)) => self.phase = Phase::Asking,
            // Nothing is lost by a pause, as when the daemon is updated.
            Err(_) if !self.link.failed(Instant::now()) && !matches!(was, Phase::Asking | Phase::NoDaemon(_)) => return cx.notify(),
            Err(e) => self.phase = Phase::NoDaemon(e),
            Ok(s) => {
                self.link.answered();
                self.starting = None;
                self.start_failed.clear();
                self.moving = None;
                self.phase = if s["vault"].is_null() {
                    Phase::NoVault
                } else if s["locked"] == true || self.locking {
                    Phase::Locked
                } else {
                    Phase::Open
                };
                let back = s["online"] == true && !self.online;
                self.online = s["online"] == true;
                let head = s["head"].as_u64().unwrap_or(self.head);
                let moved = head != self.head;
                self.head = head;
                self.status = s;
                // A window that opens while this computer joins goes on.
                let code = text(&self.status, "pairingCode").to_string();
                if self.phase == Phase::NoVault && !code.is_empty() && was == Phase::Asking {
                    self.setup = Setup::Waiting { code };
                    self.poll_pairing(cx);
                }
                if self.phase == Phase::Open {
                    if moved || back {
                        self.pictures.again(Instant::now());
                    }
                    if moved || back || was != Phase::Open {
                        self.load(cx);
                    } else if self.online && !self.list.ready() && !self.list.failed.is_empty() {
                        self.load_folder(cx);
                    }
                    if was != Phase::Open {
                        self.load_evidence(cx);
                        self.load_pairings(cx);
                    }
                }
            }
        }
        if let Ok(j) = jobs {
            self.jobs = j["jobs"].as_array().cloned().unwrap_or_default();
            self.jobs.reverse();
        }
        if self.phase != was {
            match self.phase {
                Phase::Locked => {
                    self.forget(cx);
                    let f = self.fields.unlock.read(cx).focus_handle_of();
                    window.focus(&f, cx);
                }
                Phase::Open => window.focus(&self.list_focus.clone(), cx),
                _ => {
                    self.forget(cx);
                    window.focus(&self.root.clone(), cx);
                }
            }
        }
        cx.notify();
    }

    /// Drops everything decrypted from the window, and every answer that is
    /// still under way. Only the identifier of the open folder stays.
    pub(super) fn forget(&mut self, cx: &mut Context<Self>) {
        self.requests.forget();
        if !self.list.folder.is_empty() {
            self.place = Some(self.list.folder.clone());
        }
        let sort = self.list.sort;
        self.list = List::default();
        self.list.sort = sort;
        self.trail = Trail::default();
        self.vault = Value::Null;
        self.folders = Folders::default();
        self.jobs.clear();
        self.trash.clear();
        self.devices.clear();
        self.pairings.clear();
        self.coverage = Value::Null;
        self.access.clear();
        self.plans = Value::Null;
        self.unread = None;
        self.pictures.forget();
        self.unfolded.clear();
        self.menu = None;
        self.dialogs.forget();
        self.close_toast();
        self.last_undo = None;
        self.searching = false;
        self.search_failed.clear();
        self.setup_error.clear();
        self.setup_busy = false;
        self.busy = false;
        self.panel = false;
        self.head = 0;
        self.view = View::Files;
        for f in self.fields.all() {
            f.update(cx, |f, cx| f.clear(cx));
        }
    }

    /// The button Lock: the window forgets at once, and says so when the
    /// daemon did not lock.
    pub(super) fn lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.forget(cx);
        self.phase = Phase::Locked;
        self.locking = true;
        self.lock_failed.clear();
        self.ask_across(json!({"op": "lock"}), cx, |this, r, _| this.lock_ended(r));
        let f = self.fields.unlock.read(cx).focus_handle_of();
        window.focus(&f, cx);
        cx.notify();
    }

    pub(super) fn lock_ended(&mut self, r: Reply) {
        self.locking = false;
        // A state that was read before the lock is not that after it.
        self.requests.forget();
        if let Err(e) = r {
            self.lock_failed = ui::sentence(&e);
        }
    }

    /// Reads the state that the open surface shows.
    pub(super) fn load(&mut self, cx: &mut Context<Self>) {
        let view = |name| json!({"op": "view", "view": name, "params": {}});
        self.read(Reading::Vault, view("vault"), cx, |this, r, _| {
            if let Ok(v) = r {
                this.vault = v;
            }
        });
        self.load_folder(cx);
        self.read(Reading::Folders, view("folders"), cx, |this, r, _| {
            if let Some(f) = r.ok().and_then(|v| v["folders"].as_array().cloned()) {
                this.folders = Folders::new(f);
            }
        });
        self.load_page(cx);
    }

    /// What the marks of the files rest on. It changes seldom, and reading
    /// it may wait for the service.
    pub(super) fn load_evidence(&mut self, cx: &mut Context<Self>) {
        self.read(Reading::Coverage, json!({"op": "coverage"}), cx, |this, r, _| {
            if let Ok(v) = r {
                this.coverage = v;
            }
        });
        self.read(Reading::Access, json!({"op": "access-list"}), cx, |this, r, _| {
            if let Ok(v) = r {
                this.access = v["paths"].as_array().cloned().unwrap_or_default();
            }
        });
    }

    /// Notes that the surface `view` was read, or why it was not.
    fn was_read(&mut self, view: View, r: &Reply) {
        if self.view == view {
            self.unread = r.as_ref().err().map(|e| ui::sentence(e));
        }
    }

    pub(super) fn load_page(&mut self, cx: &mut Context<Self>) {
        match self.view {
            View::Trash => self.read(Reading::Trash, Self::view_change("trashList", json!({})), cx, |this, r, _| {
                this.was_read(View::Trash, &r);
                this.trash = r.ok().and_then(|v| v["items"].as_array().cloned()).unwrap_or_default();
            }),
            View::Devices => {
                self.read(Reading::Devices, json!({"op": "devices"}), cx, |this, r, _| {
                    this.was_read(View::Devices, &r);
                    this.devices = r.ok().and_then(|v| v["devices"].as_array().cloned()).unwrap_or_default();
                });
                self.load_pairings(cx);
            }
            View::Storage => {
                self.load_evidence(cx);
                self.read(Reading::Plans, json!({"op": "gc-list"}), cx, |this, r, _| {
                    this.was_read(View::Storage, &r);
                    this.plans = r.unwrap_or(Value::Null);
                })
            }
            _ => {}
        }
    }

    /// A request to join changes no revision, so it is asked for by itself.
    fn load_pairings(&mut self, cx: &mut Context<Self>) {
        self.read(Reading::Pairings, json!({"op": "pairings"}), cx, |this, r, _| {
            if let Ok(v) = r {
                this.pairings = v["pairings"].as_array().cloned().unwrap_or_default();
            }
        });
    }

    pub(super) fn load_folder(&mut self, cx: &mut Context<Self>) {
        if self.list.folder.is_empty()
            && let Some(place) = &self.place
        {
            self.list.folder = place.clone();
        }
        let id = self.list.folder.clone();
        let saved = self.list.saved_edits();
        self.read(Reading::Folder, Self::view_change("folder", json!({"id": id})), cx, move |this, r, cx| this.got_folder(&id, &saved, r, cx));
    }

    pub(super) fn got_folder(&mut self, id: &str, saved: &[usize], r: Reply, cx: &mut Context<Self>) {
        self.list.drop_edits(saved);
        // The folder of before the lock may be gone since.
        let gone = match &r {
            Ok(v) => v["trashed"] == true,
            Err(_) => self.online,
        };
        if gone && self.place.as_deref() == Some(id) {
            self.place = None;
            self.list.open("");
            return self.load_folder(cx);
        }
        if r.is_ok() && self.list.folder == id {
            self.place = None;
        }
        self.list.read(id, r.map_err(|e| ui::sentence(&e)));
        self.want_all(cx);
        // Matches are of the vault as it was; look again.
        if self.list.found.is_some() {
            self.run_search(cx);
        }
    }

    /// Where the person is, to come back to it.
    fn here(&self, cx: &App) -> Place {
        let row = self.list.rows.get(self.list.cursor).map(|e| text(e, "id").to_string());
        Place { view: self.view, folder: self.list.folder.clone(), query: self.fields.search.read(cx).text(), row }
    }

    /// Back, or Forward again.
    pub(super) fn travel(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.phase != Phase::Open || self.covered() {
            return;
        }
        let now = self.here(cx);
        let Some(to) = self.trail.step(back, now) else { return };
        if to.view != View::Files {
            // The list, which may have the keyboard, goes away.
            self.refocus = true;
            return self.show_page(to.view, cx);
        }
        self.show_folder(&to.folder, window, cx);
        self.list.wanted = to.row;
        if !to.query.is_empty() {
            self.fields.search.update(cx, |f, cx| f.set(&to.query, None, cx));
        }
    }

    pub(super) fn open_folder(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let to = Place { view: View::Files, folder: id.into(), query: String::new(), row: None };
        self.trail.leave(self.here(cx), &to);
        self.show_folder(id, window, cx);
    }

    fn show_folder(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.view = View::Files;
        self.place = None;
        self.list.open(id);
        self.opened = Instant::now();
        self.scroll = UniformListScrollHandle::new();
        self.fields.search.update(cx, |f, cx| {
            if !f.text().is_empty() {
                f.set("", None, cx)
            }
        });
        self.load_folder(cx);
        window.focus(&self.list_focus.clone(), cx);
        // Then the skeleton shows, if there is still no answer.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SKELETON).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn go(&mut self, view: View, cx: &mut Context<Self>) {
        let from = self.here(cx);
        self.trail.leave(from.clone(), &Place { view, ..from });
        self.show_page(view, cx);
    }

    fn show_page(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        self.unread = matches!(view, View::Trash | View::Devices | View::Storage).then(|| "Reading…".to_string());
        if view == View::Settings {
            let name = text(&self.vault, "name").to_string();
            self.fields.vault.update(cx, |f, cx| f.set(&name, None, cx));
        }
        if matches!(view, View::Transfers | View::Settings) {
            for (f, name) in [(&self.fields.send, "upload"), (&self.fields.receive, "download")] {
                let shown = self.status["limits"][name].as_u64().map_or(String::new(), transfers::megabytes);
                f.update(cx, |f, cx| f.set(&shown, None, cx));
            }
        }
        self.load_page(cx);
        cx.notify();
    }

    /// Waits for the end of typing, so that not every key is a search.
    pub(super) fn search_soon(&mut self, cx: &mut Context<Self>) {
        let q = self.fields.search.read(cx).text();
        if q.trim().is_empty() {
            return self.run_search(cx);
        }
        self.view = View::Files;
        self.searching = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            this.update(cx, |this, cx| {
                if this.fields.search.read(cx).text() == q {
                    this.run_search(cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn run_search(&mut self, cx: &mut Context<Self>) {
        let q = self.fields.search.read(cx).text();
        if q.trim().is_empty() {
            self.searching = false;
            self.search_failed.clear();
            self.list.leave_search();
            return cx.notify();
        }
        self.searching = true;
        self.read(Reading::Search, Self::view_change("search", json!({"query": q})), cx, move |this, r, cx| {
            // An answer to older text does not replace a newer one.
            if this.fields.search.read(cx).text() != q {
                return;
            }
            this.searching = false;
            match r {
                Ok(v) => {
                    this.search_failed.clear();
                    this.list.matches(v);
                }
                Err(e) => this.search_failed = ui::sentence(&e),
            }
        });
    }

    pub(super) fn say(&mut self, what: impl Into<String>, cx: &mut Context<Self>) {
        self.say_undo(what.into(), None, cx)
    }

    /// A failure stays on screen until it is closed.
    pub(super) fn fail(&mut self, why: &str, cx: &mut Context<Self>) {
        self.say_undo(ui::sentence(why), None, cx);
        self.toast_failed = true;
    }

    /// Says what happened, for longer when it can be taken back, and as long
    /// as the pointer is on it.
    pub(super) fn say_undo(&mut self, what: String, undo: Option<Value>, cx: &mut Context<Self>) {
        let time = Duration::from_secs(if undo.is_some() { 12 } else { 6 });
        self.toast = what;
        self.toast_failed = false;
        self.undo = undo;
        self.toast_count += 1;
        let mine = self.toast_count;
        cx.spawn(async move |this, cx| {
            let mut time = time;
            loop {
                cx.background_executor().timer(time).await;
                let over = this.update(cx, |this, cx| {
                    let mine = this.toast_count == mine && !this.toast_failed;
                    if mine && this.toast_held {
                        return false;
                    }
                    if mine {
                        this.close_toast();
                        cx.notify();
                    }
                    true
                });
                if over.unwrap_or(true) {
                    return;
                }
                time = Duration::from_secs(2);
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn close_toast(&mut self) {
        self.toast.clear();
        self.undo = None;
        self.toast_failed = false;
        self.toast_held = false;
    }

    /// Takes the last change of the files back, from its message or with
    /// Ctrl+Z, until there is another change.
    pub(super) fn undo_last(&mut self, cx: &mut Context<Self>) {
        if let Some(undo) = self.last_undo.take() {
            self.close_toast();
            self.change(undo, "", cx);
        }
    }

    /// One change from a page or a message; a failure is said and a success
    /// reads the state again. Open dialogs are not its business.
    pub(super) fn change(&mut self, request: Value, done: impl Into<String>, cx: &mut Context<Self>) {
        let done = done.into();
        self.busy = true;
        self.ask(request, cx, move |this, r, cx| {
            this.busy = false;
            this.changed(r, done, cx);
        });
        cx.notify();
    }

    fn changed(&mut self, r: Reply, done: String, cx: &mut Context<Self>) {
        match r {
            Ok(_) => {
                self.load(cx);
                self.load_evidence(cx);
                if !done.is_empty() {
                    self.say(done, cx);
                }
            }
            Err(e) => self.fail(&e, cx),
        }
    }

    /// One change that the open dialog asks for: only that dialog closes,
    /// or says what went wrong.
    pub(super) fn change_in(&mut self, request: Value, done: impl Into<String>, cx: &mut Context<Self>) {
        let Some(number) = self.dialogs.number() else { return };
        let done = done.into();
        self.dialogs.work(number);
        self.ask(request, cx, move |this, r, cx| {
            if let Err(e) = &r
                && this.dialogs.fail(number, ui::sentence(e))
            {
                return;
            }
            this.dialogs.close(number);
            this.changed(r, done, cx);
        });
        cx.notify();
    }

    pub(super) fn view_change(view: &str, params: Value) -> Value {
        json!({"op": "view", "view": view, "params": params})
    }
}
