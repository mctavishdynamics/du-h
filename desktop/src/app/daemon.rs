//! What the window asks of the daemon, and what it does with the answers.

use futures_channel::oneshot;

use super::*;

impl Drive {
    /// One request on a thread of its own, so that a slow one holds up
    /// nothing else. `work` runs there too.
    pub(super) fn call<R: Send + 'static>(&self, request: Value, work: impl FnOnce(Reply) -> R + Send + 'static) -> oneshot::Receiver<R> {
        let paths = self.paths.clone();
        let request = self.about(request);
        let (tx, rx) = oneshot::channel();
        // Without a thread the sender is dropped, which the caller sees.
        let _ = std::thread::Builder::new().name("daemon".into()).spawn(move || {
            let answer = ipc::ask(&paths, request).map_err(|r| match r.code.as_deref() {
                Some("kitProtected") => kit::PROTECTED.into(),
                Some("needsPassphrase") => shares::NEEDS_PASSPHRASE.into(),
                _ => r.text,
            });
            let _ = tx.send(work(answer));
        });
        rx
    }

    fn send(
        &mut self,
        request: Value,
        ticket: Option<requests::Ticket>,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) -> bool + 'static,
    ) {
        let answer = self.call(request, |r| r);
        cx.spawn(async move |this, cx| {
            let reply = answer.await.unwrap_or_else(|_| Err("this computer is out of threads".into()));
            this.update(cx, |this, cx| {
                if ticket.is_none_or(|t| this.requests.accept(t)) {
                    // Only what changes something draws the window again.
                    if then(this, reply, cx) {
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// A change or an action. Its answer does not count after a lock.
    pub(super) fn ask(&mut self, request: Value, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static) {
        let ticket = self.requests.ticket(None);
        self.send(request, Some(ticket), cx, |this, r, cx| {
            then(this, r, cx);
            true
        });
    }

    /// The few whose answer counts also when the window forgot the vault
    /// meanwhile. `then` must not put anything decrypted into the window.
    pub(super) fn ask_across(&mut self, request: Value, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static) {
        self.send(request, None, cx, |this, r, cx| {
            then(this, r, cx);
            true
        });
    }

    /// Reads something; an older answer never replaces a newer one.
    pub(super) fn read(&mut self, what: Reading, request: Value, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static) {
        self.look(what, request, cx, |this, r, cx| {
            then(this, r, cx);
            true
        });
    }

    /// As `read`, for what is asked again and again: `then` says whether
    /// something on screen changed.
    pub(super) fn look(&mut self, what: Reading, request: Value, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) -> bool + 'static) {
        let ticket = self.requests.ticket(Some(what));
        self.send(request, Some(ticket), cx, then);
    }

    /// Whether the state may change at any moment, or the person looks.
    fn is_lively(&self, window: &Window) -> bool {
        window.is_window_active() || self.view == View::Devices || self.phase != Phase::Open || !self.running.is_empty() || !self.batches.is_empty() || self.jobs.iter().any(moves)
    }

    /// Asks for the state and the jobs every second, or every five while
    /// nothing moves behind other windows, and for the history twice a
    /// minute, since other devices may change the vault. An event of the
    /// daemon makes it ask at once.
    pub(super) fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut events = events::listen(self.paths.clone());
        cx.spawn_in(window, async move |this, cx| {
            // The time that has passed since each of the slower readings.
            let (mut history, mut asking, mut words) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
            let mut early = Duration::from_secs(3);
            loop {
                let Ok((ticket, answer)) = this.update(cx, |t, _| {
                    let paths = t.paths.clone();
                    let ticket = t.requests.ticket(Some(Reading::Status));
                    let jobs = t.about(json!({"op": "jobs", "since": t.jobs_seen}));
                    let links = t.about(json!({"op": "fetches", "known": true}));
                    (ticket, t.call(json!({"op": "status"}), move |s| {
                        // One silence is enough to wait for.
                        let jobs = if s.is_ok() { ipc::call(&paths, jobs) } else { Err(String::new()) };
                        // A daemon that fell silent in between is silent.
                        match jobs {
                            Err(e) if e == ipc::SILENT => (Err(e), Err(String::new()), Err(String::new())),
                            jobs => {
                                let links = if jobs.is_ok() { ipc::call(&paths, links) } else { Err(String::new()) };
                                (s, jobs, links)
                            }
                        }
                    }))
                }) else {
                    return;
                };
                let answer = answer.await;
                let every = this.update_in(cx, |this, window, cx| {
                    let every = Duration::from_secs(if this.is_lively(window) { 1 } else { 5 });
                    let Ok((status, jobs, links)) = answer else { return every };
                    if !this.requests.accept(ticket) {
                        return every;
                    }
                    this.absorb(status, jobs, window, cx);
                    // A daemon from before this says nothing of it.
                    if this.phase == Phase::Open && links.is_ok_and(|v| this.got_links(&v, cx)) {
                        cx.notify();
                    }
                    this.show_shares();
                    this.drop_lost_share(cx);
                    if matches!(this.phase, Phase::NoVault | Phase::Locked | Phase::Open) {
                        this.follow_old(cx);
                    }
                    if this.phase != Phase::Open {
                        return every;
                    }
                    if history >= Duration::from_secs(30) {
                        history = Duration::ZERO;
                        this.look(Reading::Refresh, json!({"op": "refresh"}), cx, |_, _, _| false);
                        this.load_evidence(cx);
                    }
                    let pause = if this.view == View::Devices { 3 } else { 30 };
                    if this.owner() && asking >= Duration::from_secs(pause) {
                        asking = Duration::ZERO;
                        this.load_pairings(cx);
                        if this.view == View::Devices {
                            this.watch_workers(cx);
                        }
                    }
                    if this.view == View::Settings {
                        this.load_index(cx);
                        this.load_export(cx);
                    }
                    if this.view == View::Files && this.list.found.is_none() && this.list.ready() && early >= Duration::from_secs(3) {
                        early = Duration::ZERO;
                        this.load_uploading(cx);
                    }
                    // Fragments that arrive change the matches on screen.
                    if this.view == View::Files && this.list.found.as_ref().is_some_and(super::files::index_moves) {
                        this.search_again(cx);
                    }
                    if this.view.browses() && this.pictures.is_due(Instant::now()) {
                        cx.notify();
                    }
                    // "5 min ago" is another time after a minute.
                    if words >= Duration::from_secs(60) {
                        words = Duration::ZERO;
                        cx.notify();
                    }
                    every
                });
                let Ok(every) = every else { return };
                let since = Instant::now();
                let timer = cx.background_executor().timer(every);
                let passed = if events::first(timer, &mut events).await { since.elapsed() } else { every };
                for t in [&mut history, &mut asking, &mut words, &mut early] {
                    *t += passed;
                }
            }
        })
        .detach();
    }

    pub(super) fn absorb(&mut self, status: Reply, jobs: Reply, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.phase.clone();
        let mut changed = self.link.is_silent();
        let mut arrived = false;
        match status {
            Err(_) if self.moving.is_some_and(|at| at.elapsed() < Duration::from_secs(15)) => self.phase = Phase::Asking,
            // A daemon that hangs keeps the page, and the banner offers to
            // start it again.
            Err(e) if e == ipc::SILENT && !matches!(was, Phase::Asking | Phase::NoDaemon(_)) => {
                if !self.link.hangs() {
                    cx.notify();
                }
                return self.link.hung(Instant::now());
            }
            // Nothing is lost by a pause, as when the daemon is updated.
            Err(_) if !self.link.failed(Instant::now()) && !matches!(was, Phase::Asking | Phase::NoDaemon(_)) => {
                // The banner says it once.
                if !changed {
                    cx.notify();
                }
                return;
            }
            Err(e) => self.phase = Phase::NoDaemon(e),
            Ok(s) => {
                self.link.answered();
                changed |= self.whole != s;
                let s = self.status_here(s);
                changed |= self.starting.is_some() || !self.start_failed.is_empty() || self.moving.is_some();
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
                changed |= self.status != s;
                let old = std::mem::replace(&mut self.status, s);
                if self.phase == Phase::NoVault {
                    let account = |s: &Value| (s["account"]["signedIn"] == true, s["account"]["waiting"] == true);
                    let (before, now) = (account(&old), account(&self.status));
                    if was != Phase::NoVault || !before.0 && now.0 || before.1 && !now.1 && now.0 {
                        arrived = true;
                    }
                }
                // A window that opens while this computer joins goes on.
                let code = text(&self.status, "pairingCode").to_string();
                if self.phase == Phase::NoVault && !code.is_empty() && was == Phase::Asking {
                    self.setup = Setup::Waiting { code };
                    self.join_ends = self.status["pairingExpiresAt"].as_i64().unwrap_or(0);
                    self.poll_pairing(cx);
                } else if self.phase == Phase::NoVault && std::mem::take(&mut self.rejoin) {
                    self.begin(Setup::Join, window, cx);
                }
                if self.undecided() && (self.history.is_null() || moved) {
                    self.load_history(cx);
                } else if !self.undecided() {
                    self.history = Value::Null;
                }
                if self.phase == Phase::Open {
                    self.follow_run(&old, cx);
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
                    if was != Phase::Open && let Some(view) = self.wanted.take() {
                        self.go(view, cx);
                    }
                }
            }
        }
        if let Ok(j) = jobs {
            self.jobs_seen = text(&j, "change").to_string();
            if j["unchanged"] != true {
                let mut jobs = j["jobs"].as_array().cloned().unwrap_or_default();
                jobs.reverse();
                changed |= jobs != self.jobs;
                self.got_jobs(jobs, cx);
            }
        }
        if self.phase != was {
            changed = true;
            match self.phase {
                Phase::Locked => {
                    // While a computer joins, its keys are there a moment
                    // before the vault is open. What joining had to say is
                    // said once and must not go with that.
                    let said = match self.dialogs.open().map(|o| &o.modal) {
                        Some(Modal::Note { title, lines }) if was == Phase::NoVault => Some(Modal::Note { title: title.clone(), lines: lines.clone() }),
                        _ => None,
                    };
                    self.forget(cx);
                    if let Some(note) = said {
                        self.dialogs.show(note);
                    }
                    let f = self.fields.unlock.read(cx).focus_handle_of();
                    window.focus(&f, cx);
                }
                // What joining had to say keeps the keyboard.
                Phase::Open if self.dialogs.is_open() => self.dialog_before = Some(self.list_focus.clone()),
                Phase::Open => window.focus(&self.list_focus.clone(), cx),
                _ => {
                    self.forget(cx);
                    window.focus(&self.root.clone(), cx);
                }
            }
        }
        if arrived {
            self.arrive(window, cx);
        }
        if self.phase == Phase::NoVault {
            self.ask_service(cx);
        }
        if changed {
            cx.notify();
        }
    }

    /// Setting up begins, or the sign-in ended: the field that is needed
    /// next has the keyboard.
    fn arrive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let service = text(&self.status["account"], "service").to_string();
        self.fields.service.update(cx, |f, cx| if f.text().is_empty() && !service.is_empty() { f.set(&service, None, cx) });
        let typed = self.fields.service.read(cx).text();
        if self.status["account"]["signedIn"] == true && (!self.elsewhere || self.signed_in(typed.trim())) {
            self.signed_in_now(window, cx);
        } else if !matches!(self.setup, Setup::Waiting { .. }) {
            let f = self.fields.service.read(cx).focus_handle_of();
            window.focus(&f, cx);
        }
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
        self.jobs_seen.clear();
        self.batches.clear();
        self.gathering.clear();
        self.unpictured.clear();
        self.sheets.clear();
        self.stop_playing(cx);
        self.checked.clear();
        self.recovery = Value::Null;
        self.index = Value::Null;
        self.deployment = Default::default();
        self.account = Default::default();
        self.held.clear();
        self.links = Default::default();
        self.verifying = Default::default();
        self.limit = Value::Null;
        self.old = Default::default();
        self.history = Value::Null;
        self.history_failed.clear();
        self.running.clear();
        self.hovered = None;
        self.shelves.clear();
        self.shelving.clear();
        self.scrolls.clear();
        self.marks.clear();
        self.shown_way.clear();
        self.steps.clear();
        self.naming = None;
        self.peek = None;
        self.full = false;
        self.enlarged = false;
        self.from_tiles = false;
        self.selecting = false;
        self.clicked.clear();
        self.trash.clear();
        self.devices.clear();
        self.people.clear();
        self.pairings.clear();
        self.coverage = Value::Null;
        self.access.clear();
        self.together = Value::Null;
        self.plans = Value::Null;
        self.unread = None;
        self.pictures.forget();
        self.menu = None;
        self.dialogs.forget();
        self.toasts.clear();
        self.toast_held = false;
        self.searching = false;
        self.search_failed.clear();
        self.setup_error.clear();
        self.setup_busy = false;
        self.head = 0;
        self.view = View::Files;
        for f in self.fields.all() {
            f.update(cx, |f, cx| f.clear(cx));
        }
    }

    /// The button Lock: the window forgets at once, and says so when the
    /// daemon did not lock.
    /// What a lock stops, by name.
    pub(super) fn unfinished(&self) -> Vec<String> {
        let jobs = self.jobs.iter().filter(|j| transfers::moves(j) || text(j, "state") == "reconciling");
        let old = matches!(text(&self.status, "import"), "reading" | "importing" | "waitingForNetwork").then(|| "The import of the old vault".to_string());
        jobs.map(|j| text(j, "name").to_string()).chain(old).collect()
    }

    /// Locks, after a question that names the transfers that will wait.
    pub(super) fn ask_lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The shortcut once more answers the question.
        let asked = matches!(self.dialogs.open().map(|o| &o.modal), Some(Modal::Lock));
        if asked || self.unfinished().is_empty() {
            return self.lock(window, cx);
        }
        self.dialogs.show(Modal::Lock);
        cx.notify();
    }

    pub(super) fn lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shared.take().is_some() {
            self.list.folder.clear();
            self.place = None;
        }
        self.own_name.clear();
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
        self.load_shelves(true, cx);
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
        self.look(Reading::Coverage, json!({"op": "coverage"}), cx, |this, r, _| r.is_ok_and(|v| replaced(&mut this.coverage, v)));
        self.look(Reading::Access, json!({"op": "access-list"}), cx, |this, r, _| {
            r.is_ok_and(|v| {
                let one = replaced(&mut this.together, v["together"].clone());
                replaced(&mut this.access, v["paths"].as_array().cloned().unwrap_or_default()) || one
            })
        });
    }

    /// Notes that the surface `view` was read, or why it was not.
    pub(super) fn was_read(&mut self, view: View, r: &Reply) {
        if self.view == view {
            self.unread = r.as_ref().err().map(|e| ui::sentence(e));
        }
    }

    pub(super) fn load_page(&mut self, cx: &mut Context<Self>) {
        match self.view {
            View::Trash => self.read(Reading::Trash, Self::view_change("trashList", json!({})), cx, |this, r, _| {
                this.was_read(View::Trash, &r);
                this.trash_size = r.as_ref().ok().and_then(|v| v["size"].as_u64()).unwrap_or(0);
                this.trash = r.ok().and_then(|v| v["items"].as_array().cloned()).unwrap_or_default();
                if this.view == View::Trash {
                    this.list.matches(json!({"entries": this.trash}));
                    // One is always selected, so that its actions show.
                    if this.list.selected.is_empty() || this.list.picked().is_empty() {
                        this.list.selected.clear();
                        this.list.select(this.list.cursor, false, false);
                    }
                }
            }),
            View::Devices => {
                self.read(Reading::Devices, json!({"op": "devices"}), cx, |this, r, _| {
                    this.was_read(View::Devices, &r);
                    this.devices = r.ok().and_then(|v| v["devices"].as_array().cloned()).unwrap_or_default();
                });
                self.load_pairings(cx);
                self.load_people(cx);
            }
            View::People => {
                self.load_people(cx);
                self.load_limit(cx);
            }
            View::Storage => {
                self.load_evidence(cx);
                self.load_account(cx);
                self.load_limit(cx);
                self.read(Reading::Plans, json!({"op": "gc-list"}), cx, |this, r, _| {
                    this.was_read(View::Storage, &r);
                    this.plans = r.unwrap_or(Value::Null);
                })
            }
            View::Transfers => self.load_held(cx),
            View::Shared => self.show_shares(),
            View::Settings => {
                self.load_recovery(cx);
                self.load_deployment(cx);
                self.load_account(cx);
                self.load_limit(cx);
                self.ask_service(cx);
            }
            View::Recent => self.read(Reading::Search, Self::view_change("recent", json!({})), cx, |this, r, cx| {
                if this.view != View::Recent {
                    return;
                }
                match r {
                    Ok(v) => {
                        this.search_failed.clear();
                        this.list.matches(v);
                        this.want_all(cx);
                    }
                    Err(e) => this.search_failed = ui::sentence(&e),
                }
            }),
            _ => {}
        }
    }

    /// F5: asks the service for news and reads everything again.
    pub(super) fn read_again(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Open {
            return;
        }
        self.ask(json!({"op": "refresh"}), cx, |this, r, cx| {
            if let Err(e) = r {
                this.fail(&e, cx);
            }
            this.load(cx);
        });
        self.load(cx);
        self.load_evidence(cx);
    }

    /// A request to join changes no revision, so it is asked for by itself.
    pub(super) fn load_pairings(&mut self, cx: &mut Context<Self>) {
        self.look(Reading::Pairings, json!({"op": "pairings"}), cx, |this, r, _| {
            r.is_ok_and(|v| replaced(&mut this.pairings, v["pairings"].as_array().cloned().unwrap_or_default()))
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
        if let Ok(v) = &r {
            self.shelves.insert(text(v, "id").into(), v.clone());
        }
        self.list.read(id, r.map_err(|e| ui::sentence(&e)));
        self.load_shelves(false, cx);
        self.want_all(cx);
        // Matches are of the vault as it was; look again.
        if self.view == View::Files && self.list.found.is_some() {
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
        if self.phase == Phase::Open && self.full {
            return self.close_full(cx);
        }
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
        self.show_folder(&to.folder, Some(window), cx);
        if let Some(row) = &to.row {
            self.list.show(row);
        }
        if !to.query.is_empty() {
            // The match that was opened is selected again once they are there.
            self.found_again = to.row.map(|row| (to.query.clone(), row));
            self.fields.search.update(cx, |f, cx| f.set(&to.query, None, cx));
        }
    }

    pub(super) fn open_folder(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let to = Place { view: View::Files, folder: id.into(), query: String::new(), row: None };
        self.trail.leave(self.here(cx), &to);
        self.show_folder(id, Some(window), cx);
    }

    /// Notes where the keyboard is in the folder that is left.
    fn mark_row(&mut self) {
        if self.view == View::Files && self.list.found.is_none() && let Some(e) = self.list.rows.get(self.list.cursor) {
            self.marks.insert(self.list.folder.clone(), text(e, "id").into());
        }
    }

    pub(super) fn show_folder(&mut self, id: &str, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.mark_row();
        self.view = View::Files;
        self.place = None;
        self.naming = None;
        self.from_tiles = false;
        self.selecting = false;
        self.enlarged = false;
        self.list.open(id);
        self.list.resume = self.marks.get(id).cloned();
        self.opened = Instant::now();
        self.scroll = self.scrolls.entry(id.into()).or_default().clone();
        self.tile_scroll = UniformListScrollHandle::new();
        self.to_end = true;
        // What was read of it before shows until it is read again.
        if let Some(known) = self.shelves.get(id).cloned() {
            self.list.read(id, Ok(known));
        }
        self.fields.search.update(cx, |f, cx| {
            if !f.text().is_empty() {
                f.set("", None, cx)
            }
        });
        self.load_folder(cx);
        match window {
            Some(window) => window.focus(&self.list_focus.clone(), cx),
            None => self.refocus = true,
        }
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
        self.mark_row();
        self.view = view;
        self.old.open = false;
        self.naming = None;
        self.peek = None;
        self.from_tiles = false;
        self.selecting = false;
        self.enlarged = false;
        if matches!(view, View::Recent | View::Trash | View::Shared) {
            self.fields.search.update(cx, |f, cx| f.clear(cx));
            self.search_failed.clear();
            self.list.selected.clear();
            self.list.cursor = 0;
            self.list.matches(json!({"entries": [], "reading": true}));
            self.scroll = UniformListScrollHandle::new();
            self.tile_scroll = UniformListScrollHandle::new();
            self.refocus = true;
        } else if self.fields.search.read(cx).text().trim().is_empty() {
            self.list.leave_search();
        }
        self.unread = matches!(view, View::Trash | View::Devices | View::People | View::Storage).then(|| "Reading…".to_string());
        if matches!(view, View::Settings | View::People) {
            let name = text(&self.vault, "name").to_string();
            self.fields.vault.update(cx, |f, cx| f.set(&name, None, cx));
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
        if self.view != View::Files {
            // The words stay; what another place listed goes.
            self.list.leave_search();
        }
        self.view = View::Files;
        self.from_tiles = false;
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
        let mut what = json!({"query": q});
        if self.only_here && self.may_narrow() {
            what["under"] = json!(self.list.folder);
        }
        self.read(Reading::Search, Self::view_change("search", what), cx, move |this, r, cx| {
            // An answer to older text does not replace a newer one.
            if this.fields.search.read(cx).text() != q {
                return;
            }
            this.searching = false;
            match r {
                Ok(v) => {
                    this.search_failed.clear();
                    this.list.matches(v);
                    if let Some((_, row)) = this.found_again.take().filter(|x| x.0 == q) {
                        this.list.show(&row);
                    }
                    this.want_all(cx);
                }
                Err(e) => this.search_failed = ui::sentence(&e),
            }
        });
    }

    /// The same search once more, without a sign of it, for what the index
    /// got since.
    fn search_again(&mut self, cx: &mut Context<Self>) {
        let q = self.fields.search.read(cx).text();
        let mut what = json!({"query": q});
        if self.only_here && self.may_narrow() {
            what["under"] = json!(self.list.folder);
        }
        self.look(Reading::Search, Self::view_change("search", what), cx, move |this, r, cx| {
            let Ok(v) = r else { return false };
            if this.fields.search.read(cx).text() != q || this.list.found.as_ref() == Some(&v) {
                return false;
            }
            this.list.matches(v);
            this.want_all(cx);
            true
        });
    }

    /// The open folder is one below the top, so that a search can stay in it.
    pub(super) fn may_narrow(&self) -> bool {
        !self.list.folder.is_empty() && self.list.folder != text(&self.vault, "root")
    }

    /// One change from a page or a message; a failure is said and a success
    /// reads the state again. Open dialogs are not its business. `name` is
    /// what the control that started it asks `runs` for.
    pub(super) fn change(&mut self, name: impl Into<String>, request: Value, done: impl Into<String>, cx: &mut Context<Self>) {
        let (name, done) = (name.into(), done.into());
        self.running.insert(name.clone());
        self.ask(request, cx, move |this, r, cx| {
            this.running.remove(&name);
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

    /// Opens a page that another program names, once the vault is open.
    pub fn open_page(&mut self, name: &str, cx: &mut Context<Self>) {
        if name != "transfers" {
            return;
        }
        if self.phase == Phase::Open && !self.dialogs.is_open() {
            self.go(View::Transfers, cx);
        } else if self.phase != Phase::Open {
            self.wanted = Some(View::Transfers);
        }
    }

    pub(super) fn view_change(view: &str, params: Value) -> Value {
        json!({"op": "view", "view": view, "params": params})
    }
}

/// Whether the new value is another one, which then takes the place.
fn replaced<T: PartialEq>(at: &mut T, new: T) -> bool {
    let other = *at != new;
    *at = new;
    other
}
