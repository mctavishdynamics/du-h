//! The page before a vault is open: starting, unlocking, creating and
//! joining, and the vaults set aside.

use drive_system::private;

use super::*;

/// Runs the service of the session, or the program itself. An error is what
/// it said when it ended at once.
fn run_daemon(unit: bool, session: bool, again: bool, program: &Path, paths: &Paths, log: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let session = session && cfg!(target_os = "linux");
    if program.is_absolute() && !program.exists() {
        return Err(format!("{}: there is no such file. Is the drive command installed?", program.display()));
    }
    let systemctl = |what: &[&str]| Command::new("systemctl").arg("--user").args(what).output();
    // One that a window started before has a transient unit of that name.
    let unit = unit || again && session && systemctl(&["is-active", "--quiet", UNIT]).is_ok_and(|o| o.status.success());
    if unit {
        let what = if again { "restart" } else { "start" };
        let out = systemctl(&[what, UNIT]).map_err(|e| format!("systemctl: {e}"))?;
        return if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) };
    }
    if again {
        ipc::stop(paths)?;
    }
    // Without the unit it still gets a place of its own in the session, so
    // that what ends the window does not end it.
    if session {
        let done = Command::new("systemd-run")
            .args(["--user", "--collect", "--quiet", "--service-type=exec", "--unit=drive-daemon", "--property=LimitCORE=0", "--property=UMask=0077", "--property=LockPersonality=yes", "--property=NoNewPrivileges=yes", "--property=Restart=on-failure"])
            .arg(program).arg("daemon").output();
        if done.is_ok_and(|o| o.status.success()) {
            return Ok(());
        }
    }
    let folder = &paths.state;
    private::dir(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let file = private::options().create(true).write(true).truncate(true).open(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let more = file.try_clone().map_err(|e| e.to_string())?;
    // A session of its own, so that neither a terminal nor the end of the
    // window ends it.
    let mut start = Command::new(if cfg!(target_os = "linux") { Path::new("setsid") } else { program });
    if cfg!(target_os = "linux") {
        start.arg(program);
    }
    #[cfg(target_os = "macos")]
    std::os::unix::process::CommandExt::process_group(&mut start, 0);
    // Without a window of a console.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut start, 0x0800_0000);
    let mut child = start.arg("daemon").stdin(Stdio::null()).stdout(file).stderr(more).spawn()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    let status = child.wait().map_err(|e| e.to_string())?;
    let words = last_words(log);
    Err(if words.is_empty() { format!("It ended with {status} and said nothing.") } else { words })
}

/// The end of what the daemon said.
fn last_words(log: &Path) -> String {
    let all = std::fs::read(log).unwrap_or_default();
    let text = String::from_utf8_lossy(&all[all.len().saturating_sub(4096)..]).into_owned();
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(6)..].join("\n")
}

/// Whether this window may start something in the session of the person. A
/// drive with a home of its own stays out of it, and so does every test.
pub(super) fn uses_session() -> bool {
    !cfg!(test) && std::env::var_os("DRIVE_HOME").is_none()
}

/// The mark in `running` while the storage does not have the first revision.
pub(super) const FIRST: &str = "first-revision";


const UNIT: &str = "drive-daemon.service";

/// Whether the installation put the service into this session. A drive with
/// a home of its own, as in tests, never touches it.
pub(super) fn has_unit() -> bool {
    cfg!(target_os = "linux")
        && uses_session()
        && std::process::Command::new("systemctl").args(["--user", "cat", UNIT]).output().is_ok_and(|o| o.status.success())
}

const NAME: &str = if cfg!(windows) { "drive.exe" } else { "drive" };

/// The program beside this one, or the one on the path.
pub(super) fn program() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(NAME))).filter(|p| p.exists()).unwrap_or_else(|| NAME.into())
}

impl Drive {
    // -- unlock and first launch ---------------------------------------------------

    pub(super) fn unlock(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let pass = self.fields.unlock.read(cx).text();
        if pass.is_empty() || self.setup_busy || self.locking {
            return;
        }
        self.setup_busy = true;
        self.setup_error.clear();
        self.ask(json!({"op": "unlock", "passphrase": pass}), cx, |this, r, cx| {
            this.setup_busy = false;
            match r {
                Ok(_) => {
                    this.lock_failed.clear();
                    this.fields.unlock.update(cx, |f, cx| f.clear(cx))
                },
                Err(e) => this.setup_error = ui::sentence(&e),
            }
        });
        cx.notify();
    }

    pub(super) fn signed_in(&self, service: &str) -> bool {
        let a = &self.status["account"];
        a["signedIn"] == true && text(a, "service") == service.trim_end_matches('/')
    }

    /// Whether the setup is still at its first page: the server, and who
    /// signs in there.
    pub(super) fn signing(&self) -> bool {
        self.elsewhere || self.status["account"]["signedIn"] != true
    }

    /// The main button of the first page, and Enter in the address.
    pub(super) fn go_to_service(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let service = self.fields.service.read(cx).text().trim().to_string();
        if self.signed_in(&service) {
            self.signed_in_now(window, cx);
        } else {
            self.sign_in(service, cx);
        }
    }

    /// On to the choice, with the keyboard on what is suggested there.
    pub(super) fn signed_in_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.elsewhere = false;
        self.setup_error.clear();
        self.service = Value::Null;
        self.service_asked = None;
        self.account = Default::default();
        match self.setup.clone() {
            // What was begun before the session ended goes on.
            step @ (Setup::Create | Setup::Join) => self.begin(step, window, cx),
            _ => window.focus(&self.root.clone(), cx),
        }
        cx.notify();
    }

    /// How many vaults the account has decides what is suggested. The
    /// service may be slow or away, so the choice never waits for it.
    pub(super) fn ask_service(&mut self, cx: &mut Context<Self>) {
        let soon = self.service_asked.is_some_and(|at| at.elapsed() < Duration::from_secs(10));
        if !self.service.is_null() || soon || self.status["account"]["signedIn"] != true {
            return;
        }
        self.service_asked = Some(Instant::now());
        self.read(Reading::Service, json!({"op": "service-info"}), cx, |this, r, _| {
            if let Ok(v) = r {
                this.service = v;
            }
        });
        self.load_account(cx);
    }

    /// To create while the account has no vault, and to join when it has one.
    pub(super) fn suggested(&self) -> Option<Setup> {
        if self.phase != Phase::NoVault || self.setup != Setup::Choose || self.signing() || self.uninvited() || self.dialogs.is_open() {
            return None;
        }
        self.service["vaults"].as_u64().map(|n| if n == 0 { Setup::Create } else { Setup::Join })
    }

    /// Signs in through the system browser; the daemon takes the answer.
    pub(super) fn sign_in(&mut self, service: String, cx: &mut Context<Self>) {
        if service.is_empty() {
            self.setup_error = "Enter the address of the service.".into();
            return cx.notify();
        }
        self.setup_error.clear();
        self.ask(json!({"op": "sign-in", "service": service}), cx, |this, r, cx| match r {
            Ok(v) => {
                this.say("Sign in with the browser window that opened.", cx);
                cx.open_url(text(&v, "url"));
            }
            Err(e) if this.phase == Phase::Open => this.fail(&e, cx),
            Err(e) => this.setup_error = ui::sentence(&e),
        });
        cx.notify();
    }

    /// Starts the background service, or starts it again. It belongs to the
    /// session of the person, not to this window. What it says goes to a
    /// file, which the card quotes when it does not answer.
    pub(super) fn start_daemon(&mut self, again: bool, cx: &mut Context<Self>) {
        self.starting = Some(Instant::now());
        self.start_failed.clear();
        let (unit, session, program, said) = (self.unit, self.session, self.program.clone(), self.paths.state.join("start.log"));
        let paths = self.paths.clone();
        let (tx, ended) = futures_channel::oneshot::channel();
        let log = said.clone();
        let _ = std::thread::Builder::new().name("start".into()).spawn(move || {
            let _ = tx.send(run_daemon(unit, session, again, &program, &paths, &log));
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(why)) = ended.await {
                this.update(cx, |this, cx| this.start_ended(why, cx)).ok();
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(10)).await;
            this.update(cx, |this, cx| {
                if this.starting.is_some() && matches!(this.phase, Phase::NoDaemon(_)) {
                    let words = last_words(&said);
                    this.start_ended(if words.is_empty() { "It does not answer after ten seconds, and it said nothing.".into() } else { words }, cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn start_ended(&mut self, why: String, cx: &mut Context<Self>) {
        self.starting = None;
        if matches!(self.phase, Phase::NoDaemon(_)) {
            self.start_failed = why;
        } else if self.link.is_silent() {
            self.fail(&why, cx);
        }
        cx.notify();
    }

    /// The page while the daemon does not answer, or answers in another
    /// version.
    fn no_daemon(&self, t: Theme, why: &str, cx: &mut Context<Self>) -> El {
        let line = |s: &str| div().text_color(t.text_2).child(s.to_string()).into_any_element();
        let other = why.contains("different versions");
        let hangs = why == ipc::SILENT;
        let starting = self.starting.is_some();
        let mut body = if hangs {
            vec![line("Its background service runs, but it hangs. Starting it again loses nothing; transfers go on afterwards.")]
        } else if other {
            vec![line("One of them was updated and the other still runs as before. Starting the background service again brings them together; transfers go on afterwards.")]
        } else {
            vec![line("The background service of this computer keeps your keys and transfers. This window only controls it.")]
        };
        if !self.start_failed.is_empty() {
            let why = self.start_failed.clone();
            body.push(div().id("start-failed").role(Role::Alert).aria_label(format!("It did not start. {why}")).flex().flex_col().gap(em(6.))
                .child(div().text_color(t.failure).child("It did not start. This is what it said:"))
                .child(div().p(em(10.)).rounded(em(6.)).bg(t.sunken).font_family("JetBrains Mono").text_size(em(12.)).child(why)).into_any_element());
        }
        let again = other || hangs;
        let label = match (starting, again) { (true, _) => "Starting…", (_, true) => "Restart", _ => "Start it" };
        let copied = self.start_failed.clone();
        body.push(row()
            .child(button(t, "start", label, Kind::Primary, !starting, cx.listener(move |this, _, _, cx| this.start_daemon(again, cx))))
            .when(!copied.is_empty(), |d| d.child(button(t, "copy-start", "Copy the message", Kind::Plain, true, cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()));
                this.say("The message is copied.", cx);
            }))))
            .into_any_element());
        self.card(t, if hangs { "The drive on this computer does not answer" } else if other { "The window and the drive have different versions" } else { "The drive is not running" }, body)
    }

    /// Starts creating or joining with what is known already filled in.
    pub(super) fn begin(&mut self, step: Setup, window: &mut Window, cx: &mut Context<Self>) {
        self.setup = step;
        self.setup_error.clear();
        if self.setup == Setup::Create {
            self.load_offer(cx);
        }
        for (f, value) in [(&self.fields.device, self.host.as_str()), (&self.fields.vault, "My files")] {
            f.update(cx, |f, cx| {
                if f.text().is_empty() && !value.is_empty() {
                    f.set(value, None, cx)
                }
            });
        }
        let f = if self.setup == Setup::Create { &self.fields.vault } else { &self.fields.device };
        let to = f.read(cx).focus_handle_of();
        window.focus(&to, cx);
        cx.notify();
    }

    pub(super) fn enroll(&mut self, create: bool, window: &mut Window, cx: &mut Context<Self>) {
        let get = |f: &Entity<TextInput>| f.read(cx).text().trim().to_string();
        let (service, label) = (text(&self.status["account"], "service").to_string(), get(&self.fields.device));
        let pass = self.fields.pass.read(cx).text();
        let kit_pass = (create && self.protect).then(|| self.fields.kit_pass.read(cx).text());
        if self.setup_busy {
            return;
        }
        self.setup_error.clear();
        // Each reason stands under its field, which gets the keyboard.
        let f = &self.fields;
        let wrong = if label.is_empty() {
            Some((&f.device, "Give this computer a name."))
        } else if pass.chars().count() < 10 {
            Some((&f.pass, "Use at least 10 characters."))
        } else if pass != f.again.read(cx).text() {
            Some((&f.again, "The two passphrases differ."))
        } else if kit_pass.as_ref().is_some_and(|p| p.chars().count() < 8) {
            Some((&f.kit_pass, "Use at least 8 characters."))
        } else if kit_pass.as_ref().is_some_and(|p| *p != f.kit_again.read(cx).text()) {
            Some((&f.kit_again, "The two passphrases differ."))
        } else {
            None
        };
        if let Some((field, why)) = wrong {
            field.update(cx, |f, cx| f.refuse(why, cx));
            let to = field.read(cx).focus_handle_of();
            window.focus(&to, cx);
            return cx.notify();
        }
        if create && !self.deployment.agreed {
            self.setup_error = "Read what the recovery depends on, and agree to it first.".into();
            return cx.notify();
        }
        let base = json!({"service": service, "label": label, "passphrase": pass,
            "keyring": self.keyring && self.has_keyring()});
        if !create {
            self.setup_busy = true;
            let mut request = base;
            request["op"] = json!("pair");
            request["capabilities"] = json!(31);
            self.ask_across(request, cx, |this, r, cx| {
                this.setup_busy = false;
                match r {
                    Ok(v) => {
                        this.wipe_passphrases(cx);
                        this.setup = Setup::Waiting { code: text(&v, "fingerprint").into() };
                        this.join_ends = v["expiresAt"].as_i64().unwrap_or(0);
                        this.poll_pairing(cx);
                    }
                    Err(e) => this.setup_error = ui::sentence(&e),
                }
            });
            return cx.notify();
        }
        let vault = get(&self.fields.vault);
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        let chosen = cx.prompt_for_new_path(Path::new(&home), Some("drive-recovery-kit.txt"));
        cx.spawn(async move |this, cx| {
            let kit = match chosen.await {
                Ok(Ok(Some(p))) => p,
                Ok(Err(e)) => {
                    this.update(cx, |this, cx| {
                        this.setup_error = format!("The file dialog did not open: {e}");
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                _ => return,
            };
            this.update(cx, |this, cx| {
                this.setup_busy = true;
                let mut request = base;
                request["op"] = json!("create-vault");
                request["agree"] = json!(this.deployment.agreed);
                if !this.deployment.chosen().is_empty() {
                    request["profile"] = json!(this.deployment.chosen());
                }
                request["kitOut"] = json!(kit);
                if let Some(p) = &kit_pass {
                    request["kitPassphrase"] = json!(p);
                }
                this.ask_across(request, cx, move |this, r, cx| match r {
                    Ok(v) => {
                        // The vault works without its name as well.
                        if !vault.is_empty() {
                            this.ask_across(Self::view_change("nameVault", json!({"name": vault})), cx, |this, r, cx| {
                                if r.is_ok() {
                                    this.load(cx);
                                }
                            });
                        }
                        let ring = v["keyringProblem"].as_str().map(|why| format!("The keyring does not unlock this computer: {why}. The passphrase does."));
                        let prove = Modal::Prove { kit, pass: dialogs::Quiet(kit_pass), ring };
                        this.setup_busy = false;
                        this.leave_setup(cx);
                        if v["pending"] == true {
                            this.running.insert(FIRST.into());
                            this.say("The vault is made, but its first revision is not in the storage yet. This window waits for it and then asks you to open the kit.", cx);
                            this.wait_for_first(prove, cx);
                        } else {
                            this.dialogs.show(prove);
                        }
                        this.load(cx);
                    }
                    Err(e) => {
                        this.setup_busy = false;
                        this.setup_error = ui::sentence(&e);
                    }
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn has_keyring(&self) -> bool {
        matches!(text(&self.status["keyring"], "state"), "open" | "locked")
    }

    /// The end of creating or joining, also of one that was given up: no
    /// passphrase stays in the window.
    pub(super) fn leave_setup(&mut self, cx: &mut Context<Self>) {
        self.setup = Setup::Choose;
        self.protect = false;
        self.refocus = true;
        self.wipe_passphrases(cx);
    }

    fn wipe_passphrases(&mut self, cx: &mut Context<Self>) {
        for f in [&self.fields.pass, &self.fields.again, &self.fields.kit_pass, &self.fields.kit_again] {
            f.update(cx, |f, cx| f.clear(cx));
        }
    }

    /// The service has the new vault, but not yet in the storage. The kit
    /// cannot prove itself before that, so this looks again until it is. It
    /// asks for the state of the storage: a test of the kit here would count
    /// as the one that the owner has to make.
    fn wait_for_first(&mut self, prove: Modal, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                // A lock ends the wait; the kit is then tested in the settings.
                let Ok(Some(answer)) = this.update(cx, |t, _| t.runs(FIRST).then(|| t.call(json!({"op": "coverage"}), |r| r))) else { return };
                if let Ok(Ok(v)) = answer.await
                    && v["targets"].as_array().is_some_and(|l| l.iter().any(|x| x["role"] == "primary" && x["covered"].as_u64() > Some(0)))
                {
                    this.update(cx, |this, cx| {
                        if this.running.remove(FIRST) {
                            this.dialogs.show(prove);
                        }
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            }
        })
        .detach();
    }

    /// The owner opens the new kit again from where it was saved: it must
    /// restore a probe from storage by itself. The dialog says why when it
    /// does not, and stays for another try.
    pub(super) fn prove_kit(&mut self, cx: &mut Context<Self>) {
        let Some(number) = self.dialogs.number() else { return };
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Open the kit".into()) });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| {
                let path = match r {
                    Ok(Ok(Some(p))) => p[0].clone(),
                    Ok(Err(e)) => return this.dialog_error(&format!("The file dialog did not open: {e}"), cx),
                    _ => return,
                };
                let Some(dialogs::Open { number: n, modal: Modal::Prove { pass, ring, .. }, busy: false, .. }) = this.dialogs.open() else { return };
                if *n != number {
                    return;
                }
                let (pass, ring) = (pass.0.clone(), ring.clone());
                let mut request = json!({"op": "test-kit", "path": path});
                if let Some(p) = &pass {
                    request["passphrase"] = json!(p);
                }
                this.dialogs.work(number);
                this.ask(request, cx, move |this, r, cx| match r {
                    Ok(v) => {
                        this.dialogs.close(number);
                        this.kit_proved(&path, pass.is_some(), ring, &v, cx);
                    }
                    Err(e) => {
                        let why = if e == kit::PROTECTED { "This is another file: it has a passphrase, and the new kit has none.".into() } else { ui::sentence(&e) };
                        if !this.dialogs.fail(number, why.clone()) {
                            this.fail(&why, cx);
                        }
                    }
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn kit_proved(&mut self, kit: &Path, protected: bool, ring: Option<String>, answer: &Value, cx: &mut Context<Self>) {
        let proof = format!("The saved file was opened again. {}", kit::kit_note(answer));
        let guard = if protected {
            "The kit opens only with its passphrase. Keep the two apart, and both apart from this computer. Without the kit and without an enrolled device nobody can restore the files, not the operator and not support."
        } else {
            "Whoever has this file can read your files. Keep it like a key, apart from this computer, with a second copy elsewhere. Without it and without an enrolled device nobody can restore the files, not the operator and not support."
        };
        self.dialogs.show(Modal::Note {
            title: "The vault is ready".into(),
            lines: [format!("The recovery kit is at {}.", kit.display()), proof, guard.into()].into_iter().chain(ring).collect(),
        });
        self.load(cx);
    }

    /// Asks for the answer of the owner device until there is one. A fault
    /// of the network ends nothing: the request lives until its time. One that
    /// was canceled just before asks no more, or it would take the answer.
    pub(super) fn poll_pairing(&mut self, cx: &mut Context<Self>) {
        self.join_problem.clear();
        self.join_wait += 1;
        let number = self.join_wait;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let Ok(answer) = this.update(cx, |t, _| (t.join_wait == number && matches!(t.setup, Setup::Waiting { .. })).then(|| t.call(json!({"op": "pair-status"}), |r| r))) else { return };
                let Some(answer) = answer else { return };
                let Ok(r) = answer.await else { continue };
                let go_on = this.update(cx, |this, cx| {
                    // Canceled while the answer was under way.
                    if this.join_wait != number || !matches!(this.setup, Setup::Waiting { .. }) {
                        return false;
                    }
                    let mut problem = String::new();
                    let over = this.join_ends > 0 && crate::ui::now() > this.join_ends;
                    let state = r.as_ref().map(|v| text(v, "state").to_string());
                    let waits = match state.as_deref() {
                        Ok("pending") => {
                            let v = r.as_ref().expect("an answer");
                            this.join_ends = v["expiresAt"].as_i64().unwrap_or(this.join_ends);
                            problem = v["problem"].as_str().map(ui::sentence).unwrap_or_default();
                            true
                        }
                        Ok("paired") => {
                            this.first_sight(r.as_ref().expect("an answer"));
                            false
                        }
                        Ok("rejected") => {
                            this.setup_error = "The other device rejected this computer.".into();
                            false
                        }
                        // Nobody waits any more, as after a new start of the daemon.
                        Err(e) if !over && !e.contains("no pairing is in progress") => {
                            problem = ui::sentence(e);
                            true
                        }
                        Err(e) if !over => {
                            this.setup_error = ui::sentence(e);
                            false
                        }
                        _ => {
                            this.setup_error = "The request expired.".into();
                            false
                        }
                    };
                    if this.join_problem != problem {
                        this.join_problem = problem;
                        cx.notify();
                    }
                    if !waits {
                        this.leave_setup(cx);
                        cx.notify();
                    }
                    waits
                });
                if !go_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// A device that joined has nothing to compare the history with. It says
    /// so once, with the number that another device can show too.
    fn first_sight(&mut self, joined: &Value) {
        let ring = joined["keyringProblem"].as_str().map(|why| format!("The keyring does not unlock this computer: {why}. The passphrase does."));
        let first = joined["firstSight"].as_str().map(|words| {
            vec![words.to_string(), format!("The history is at revision {} now. A device of yours that is up to date shows the same number in its settings.", joined["head"])]
        });
        let lines: Vec<String> = first.into_iter().flatten().chain(ring).collect();
        if !lines.is_empty() {
            self.dialogs.show(Modal::Note { title: "This computer has joined the vault".into(), lines });
        }
    }

    pub(super) fn card(&self, t: Theme, title: &str, body: Vec<El>) -> El {
        // The margins centre the card while there is room; without it the
        // page scrolls.
        div().id("gate").size_full().overflow_y_scroll().p(em(16.)).flex().flex_col().items_center()
            .child(div().my_auto().flex_none().w_full().max_w(em(500.)).flex().flex_col().gap(em(14.))
                .child(div().px(em(2.)).flex().items_center().gap(em(8.))
                    .child(icon("vault", t.text))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Drive"))
                    .child(div().text_color(t.text_2).child(text(&self.status, "service").trim_start_matches("https://").to_string())))
                .child(
                    div()
                        .p(em(26.))
                        .flex()
                        .flex_col()
                        .gap(em(14.))
                        .rounded(em(10.))
                        .border_1()
                        .border_color(t.border)
                        .bg(t.surface)
                        .child(heading(title, 20.))
                        .children(body)
                        .when(!self.setup_error.is_empty(), |d| d.child(map::spot(div().id("error"), "error", self.setup_error.clone()).role(Role::Alert).aria_label(self.setup_error.clone()).text_color(t.failure).child(self.setup_error.clone()))),
                ))
            .into_any_element()
    }

    pub(super) fn gate(&mut self, t: Theme, cx: &mut Context<Self>) -> El {
        let line = |s: &str| div().text_color(t.text_2).child(s.to_string()).into_any_element();
        if self.old.open && matches!(self.phase, Phase::NoVault | Phase::Locked) {
            let body = self.old_body(t, cx);
            return self.card(t, "Files from a recovery kit", body);
        }
        match self.phase.clone() {
            Phase::Asking => state(t, if self.moving.is_some() { "Setting this computer up again." } else { "" }).size_full().into_any_element(),
            Phase::NoDaemon(why) => self.no_daemon(t, &why, cx),
            Phase::Locked => self.card(t, "Unlock", vec![
                self.field(t, "Unlock passphrase", &self.fields.unlock),
                row().child(button(t, "unlock", if self.setup_busy { "Unlocking…" } else { "Unlock" }, Kind::Primary, !self.setup_busy, cx.listener(|this, _, w, cx| this.unlock(w, cx))))
                    .when(self.status["keyring"]["on"] == true && self.has_keyring(), |d| d.child(button(t, "unlock-keyring", "Unlock with the keyring", Kind::Plain, !self.setup_busy, cx.listener(|this, _, _, cx| {
                        this.setup_busy = true;
                        this.setup_error.clear();
                        this.ask(json!({"op": "unlock-keyring"}), cx, |this, r, _| {
                            this.setup_busy = false;
                            if let Err(e) = r {
                                this.setup_error = ui::sentence(&e);
                            }
                        });
                        cx.notify();
                    }))))
                    .child(div().flex_1())
                    .child(button(t, "forgot", "I forgot the passphrase", Kind::Quiet, !self.setup_busy, cx.listener(|this, _, _, cx| {
                        this.dialogs.show(Modal::Forgot);
                        cx.notify();
                    })))
                    .into_any_element(),
            ]),
            _ => match self.setup.clone() {
                Setup::Choose | Setup::Create | Setup::Join if self.signing() => self.first_page(t, cx),
                Setup::Choose => {
                    let has = self.service["vaults"].as_u64();
                    let kind = |mine: bool| if mine { Kind::Primary } else { Kind::Plain };
                    let advice = match has {
                        Some(0) => "A vault holds your files, locked with keys that only your devices have. Create your first one here.",
                        Some(_) => "Your account has a vault already. Join it to see your files here.",
                        None => "Create a vault, or join the one you already have.",
                    };
                    let first = if self.uninvited() { self.invitation(t, cx) } else { vec![
                        map::spot(div().id("advice"), "advice", advice).text_color(t.text_2).child(advice).into_any_element(),
                        row()
                            .child(button(t, "create", "Create a new vault", kind(has == Some(0)), true, cx.listener(|this, _, w, cx| this.begin(Setup::Create, w, cx))))
                            .child(button(t, "join", "Join an existing vault", kind(has.is_some_and(|n| n > 0)), true, cx.listener(|this, _, w, cx| this.begin(Setup::Join, w, cx))))
                            .into_any_element(),
                    ] };
                    self.card(t, "Set up this computer", [vec![self.removed_line(t)], first, vec![
                        row().child(button(t, "elsewhere", "Use another service", Kind::Quiet, true, cx.listener(|this, _, w, cx| {
                            this.elsewhere = true;
                            this.setup_error.clear();
                            let f = this.fields.service.read(cx).focus_handle_of();
                            w.focus(&f, cx);
                            cx.notify();
                        })).px(em(0.))).into_any_element(),
                        self.old_line(t, cx),
                    ], self.shares_line(t, cx), self.kept(t, cx)].into_iter().flatten().collect())
                }
                Setup::Waiting { code } => self.card(t, "Join your vault", vec![
                    line("On a device with full access, open Devices and enter this code there."),
                    div().id("code").role(Role::Label).aria_label(code.clone()).py(em(14.)).rounded(em(6.)).bg(t.sunken).flex().justify_center()
                        .font_family("JetBrains Mono").text_size(em(20.)).child(code.clone()).into_any_element(),
                    line("The code proves that the service did not put another key in between, so copy it only from this screen."),
                    line(&if !self.join_problem.is_empty() {
                        format!("{} It asks again by itself.", self.join_problem)
                    } else if self.join_ends > 0 {
                        format!("Waiting for the approval. The request ends {}.", ui::when(self.join_ends))
                    } else {
                        "Waiting for the approval.".into()
                    }),
                    row().child(button(t, "copy-code", "Copy the code", Kind::Primary, true, cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()));
                        this.say("The code is copied.", cx);
                        cx.notify();
                    }))).child(button(t, "back", "Cancel", Kind::Plain, true, cx.listener(|this, _, _, cx| {
                        // The request and its keys go, so that nobody approves it later.
                        this.ask_across(json!({"op": "pair-cancel"}), cx, |_, _, _| {});
                        this.leave_setup(cx);
                        cx.notify()
                    }))).into_any_element(),
                ]),
                step => {
                    let create = step == Setup::Create;
                    let f = &self.fields;
                    self.card(t, if create { "Your new vault" } else { "Join your vault" }, [
                        create.then(|| self.field(t, "Name of the vault", &f.vault)),
                        Some(self.field(t, "Name of this computer", &f.device)),
                        Some(self.field(t, "Unlock passphrase for this computer, at least 10 characters", &f.pass)),
                        Some(self.field(t, "Repeat it", &f.again)),
                        Some(line(if create { "If you forget it and have no other device, only the recovery kit of the next step brings your files back." } else { "If you forget it, you join this computer again from your other device." })),
                        self.has_keyring().then(|| ui::check(t, "keyring", "Unlock when I sign in to this computer", self.keyring, cx.listener(|this, _, _, cx| {
                            this.keyring = !this.keyring;
                            cx.notify();
                        })).into_any_element()),
                        create.then(|| ui::check(t, "protect", "Protect the recovery kit with a passphrase of its own", self.protect, cx.listener(|this, _, w, cx| {
                            this.protect = !this.protect;
                            if this.protect {
                                let f = this.fields.kit_pass.read(cx).focus_handle_of();
                                w.focus(&f, cx);
                            }
                            cx.notify();
                        })).into_any_element()),
                        (create && self.protect).then(|| div().flex().flex_col().gap(em(14.))
                            .child(self.field(t, "Kit passphrase, at least 8 characters", &f.kit_pass))
                            .child(self.field(t, "Repeat the kit passphrase", &f.kit_again))
                            .child(line("A forgotten kit passphrase makes the kit useless, so keep it apart from the kit.")).into_any_element()),
                        create.then(|| div().flex().flex_col().gap(em(10.)).children(self.deployment_choice(t, cx)).into_any_element()),
                        Some(line(if create { "Next you choose where to save the recovery kit, and then open it again from there. That restores a test file with the kit alone, to prove that it works." } else { "This computer then shows a code for you to type on the device with full access." })),
                        Some(row()
                            .child(button(t, "go", if self.setup_busy { "Working…" } else if create { "Save the kit and create" } else { "Show the code" }, Kind::Primary, !self.setup_busy, cx.listener(move |this, _, w, cx| this.enroll(create, w, cx))))
                            .child(button(t, "back", "Back", Kind::Plain, true, cx.listener(|this, _, _, cx| { this.leave_setup(cx); this.setup_error.clear(); cx.notify() })))
                            .into_any_element()),
                    ].into_iter().flatten().collect())
                }
            },
        }
    }

    /// The server and the sign-in, before anything else.
    fn first_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let line = |s: &str| div().text_color(t.text_2).child(s.to_string()).into_any_element();
        let account = &self.status["account"];
        let waits = account["waiting"] == true;
        let words = if waits {
            "Waiting for the browser. This page goes on by itself.".to_string()
        } else {
            account["error"].as_str().map(ui::sentence).unwrap_or_else(|| "Signing in opens your browser. It identifies your account. It does not unlock your files.".into())
        };
        self.card(t, "Sign in", [vec![
            self.removed_line(t),
            div().child("Private storage for your files. Only your own devices can read them; the server cannot.").into_any_element(),
            self.field(t, "Address of the service", &self.fields.service),
            line(&words),
            row()
                .child(button(t, "sign-in", if waits { "Sign in again" } else { "Sign in" }, Kind::Primary, true, cx.listener(|this, _, w, cx| this.go_to_service(w, cx))))
                .when(self.elsewhere, |d| d.child(button(t, "back", "Back", Kind::Plain, true, cx.listener(|this, _, w, cx| this.signed_in_now(w, cx)))))
                .into_any_element(),
            line("The operator of the service sees your account, addresses, times and sizes. It never sees names, content, previews or keys."),
            line("The protocol has not had its external review. Keep another copy of files you cannot replace."),
            self.old_line(t, cx),
        ], self.kept(t, cx)].into_iter().flatten().collect())
    }

    /// Why this computer has no vault, when an owner device removed it.
    fn removed_line(&self, t: Theme) -> El {
        const REMOVED: &str = "A device with full access removed this computer from its vault. Its keys and cached data were deleted here; files that you downloaded stay.";
        if self.status["removed"] != true {
            return div().into_any_element();
        }
        map::spot(div().id("removed"), "removed", REMOVED).role(Role::Alert).aria_label(REMOVED).text_color(t.failure).child(REMOVED).into_any_element()
    }

    /// The vaults set aside, each with a way back.
    pub(super) fn kept(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let list = self.status["kept"].as_array().cloned().unwrap_or_default();
        list.into_iter().enumerate().map(|(i, v)| {
            let (first, second) = kept_words(&v);
            line(t).child(two(t, first, second))
                .child(button(t, ("kept", i), "Go back to it", Kind::Plain, !self.setup_busy, cx.listener(move |this, _, _, cx| {
                    if this.phase == Phase::NoVault {
                        this.switch(text(&v, "id").into(), cx);
                    } else {
                        this.dialogs.show(Modal::Leave { to: Some(v.clone()) });
                        cx.notify();
                    }
                })))
                .into_any_element()
        }).collect()
    }

    /// Sets the present vault aside and opens another, or none.
    pub(super) fn switch(&mut self, to: Value, cx: &mut Context<Self>) {
        let dialog = self.dialogs.number();
        match dialog {
            Some(number) => self.dialogs.work(number),
            None => self.setup_busy = true,
        }
        self.ask(json!({"op": "switch-vault", "to": to}), cx, move |this, r, cx| match r {
            Ok(_) => {
                this.forget(cx);
                this.place = None;
                this.setup = Setup::Choose;
                this.moving = Some(Instant::now());
                this.phase = Phase::Asking;
            }
            Err(e) => {
                this.setup_busy = false;
                match dialog {
                    Some(number) => _ = this.dialogs.fail(number, ui::sentence(&e)),
                    None => this.setup_error = ui::sentence(&e),
                }
            }
        });
        cx.notify();
    }
}

/// What tells a vault set aside from another: its own name is sealed.
pub(super) fn kept_words(v: &Value) -> (String, String) {
    let server = text(v, "service").trim_start_matches("https://").to_string();
    let id = text(v, "vault").get(..8).unwrap_or("").to_string();
    (server, format!("Vault {id}, set aside {}", ui::when(v["at"].as_i64().unwrap_or(0))))
}
