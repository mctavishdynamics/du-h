//! The page before a vault is open: starting, unlocking, creating and
//! joining, and the vaults set aside.

use super::*;

/// Runs the service of the session, or the program itself. An error is what
/// it said when it ended at once.
fn run_daemon(unit: bool, session: bool, again: bool, program: &Path, folder: &Path, log: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use std::process::{Command, Stdio};
    if program.is_absolute() && !program.exists() {
        return Err(format!("{}: there is no such file. Is the drive command installed?", program.display()));
    }
    if unit {
        let what = if again { "restart" } else { "start" };
        let out = Command::new("systemctl").args(["--user", what, UNIT]).output().map_err(|e| format!("systemctl: {e}"))?;
        return if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) };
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
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let file = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let more = file.try_clone().map_err(|e| e.to_string())?;
    // A session of its own, so that neither a terminal nor the end of the
    // window ends it.
    let mut child = Command::new("setsid").arg(program).arg("daemon").stdin(Stdio::null()).stdout(file).stderr(more).spawn()
        .map_err(|e| format!("setsid: {e}"))?;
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

const UNIT: &str = "drive-daemon.service";

/// Whether the installation put the service into this session. A drive with
/// a home of its own, as in tests, never touches it.
pub(super) fn has_unit() -> bool {
    uses_session()
        && std::process::Command::new("systemctl").args(["--user", "cat", UNIT]).output().is_ok_and(|o| o.status.success())
}

/// The program beside this one, or the one on the path.
pub(super) fn program() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("drive"))).filter(|p| p.exists()).unwrap_or_else(|| "drive".into())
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
        let folder = self.paths.state.clone();
        let (tx, ended) = futures_channel::oneshot::channel();
        let log = said.clone();
        let _ = std::thread::Builder::new().name("start".into()).spawn(move || {
            let _ = tx.send(run_daemon(unit, session, again, &program, &folder, &log));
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
        }
        cx.notify();
    }

    /// The page while the daemon does not answer, or answers in another
    /// version.
    fn no_daemon(&self, t: Theme, why: &str, cx: &mut Context<Self>) -> El {
        let line = |s: &str| div().text_color(t.text_2).child(s.to_string()).into_any_element();
        let other = why.contains("different versions");
        let starting = self.starting.is_some();
        let mut body = if other {
            vec![line("One of them was updated and the other still runs as before. Starting the background service again brings them together; transfers go on afterwards.")]
        } else {
            vec![line("The background service of this computer keeps your keys and transfers. This window only controls it.")]
        };
        if !self.start_failed.is_empty() {
            let why = self.start_failed.clone();
            body.push(div().id("start-failed").role(Role::Alert).aria_label(format!("It did not start. {why}")).flex().flex_col().gap(px(6.))
                .child(div().text_color(t.failure).child("It did not start. This is what it said:"))
                .child(div().p(px(10.)).rounded(px(6.)).bg(t.sunken).font_family("JetBrains Mono").text_size(px(12.)).child(why)).into_any_element());
        }
        let label = match (starting, other) { (true, _) => "Starting…", (_, true) => "Start it again", _ => "Start it" };
        let copied = self.start_failed.clone();
        body.push(row()
            .when(!other || self.unit, |d| d.child(button(t, "start", label, Kind::Primary, !starting, cx.listener(move |this, _, _, cx| this.start_daemon(other, cx)))))
            .when(!copied.is_empty(), |d| d.child(button(t, "copy-start", "Copy the message", Kind::Plain, true, cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()));
                this.say("The message is copied.", cx);
            }))))
            .when(other && !self.unit, |d| d.child(line("Stop the running drive daemon, then start it from this page.")))
            .into_any_element());
        self.card(t, if other { "The window and the drive have different versions" } else { "The drive is not running" }, body)
    }

    /// Starts creating or joining with what is known already filled in.
    pub(super) fn begin(&mut self, step: Setup, window: &mut Window, cx: &mut Context<Self>) {
        self.setup = step;
        self.setup_error.clear();
        let service = text(&self.status["account"], "service").to_string();
        let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        for (f, value) in [(&self.fields.service, service.as_str()), (&self.fields.device, name.trim()), (&self.fields.vault, "My files")] {
            f.update(cx, |f, cx| {
                if f.text().is_empty() && !value.is_empty() {
                    f.set(value, None, cx)
                }
            });
        }
        let f = self.fields.service.read(cx).focus_handle_of();
        window.focus(&f, cx);
        cx.notify();
    }

    pub(super) fn enroll(&mut self, create: bool, window: &mut Window, cx: &mut Context<Self>) {
        let get = |f: &Entity<TextInput>| f.read(cx).text().trim().to_string();
        let (service, label) = (get(&self.fields.service), get(&self.fields.device));
        let pass = self.fields.pass.read(cx).text();
        self.setup_error.clear();
        // Each reason stands under its field, which gets the keyboard.
        let f = &self.fields;
        let wrong = if service.is_empty() {
            Some((&f.service, "Enter the address of the service."))
        } else if !self.signed_in(&service) {
            Some((&f.service, "Sign in to the service first."))
        } else if label.is_empty() {
            Some((&f.device, "Give this computer a name."))
        } else if pass.chars().count() < 10 {
            Some((&f.pass, "Use at least 10 characters."))
        } else if pass != f.again.read(cx).text() {
            Some((&f.again, "The two passphrases differ."))
        } else {
            None
        };
        if let Some((field, why)) = wrong {
            field.update(cx, |f, cx| f.refuse(why, cx));
            let to = field.read(cx).focus_handle_of();
            window.focus(&to, cx);
            return cx.notify();
        }
        let base = json!({"service": service, "label": label, "passphrase": pass,
            "keyring": self.keyring && self.has_keyring()});
        if !create {
            self.setup_busy = true;
            let mut request = base;
            request["op"] = json!("pair");
            request["capabilities"] = json!(1 | 2 | 8);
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
                request["kitOut"] = json!(kit);
                this.ask_across(request, cx, move |this, r, cx| match r {
                    Ok(_) => {
                        // The vault works without its name as well.
                        if !vault.is_empty() {
                            this.ask_across(Self::view_change("nameVault", json!({"name": vault})), cx, |this, r, cx| {
                                if r.is_ok() {
                                    this.load(cx);
                                }
                            });
                        }
                        this.prove_kit(kit, cx)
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
        self.refocus = true;
        self.wipe_passphrases(cx);
    }

    fn wipe_passphrases(&mut self, cx: &mut Context<Self>) {
        for f in [&self.fields.pass, &self.fields.again] {
            f.update(cx, |f, cx| f.clear(cx));
        }
    }

    /// Reopens the new kit from where it was saved: it must restore a
    /// probe from storage by itself.
    pub(super) fn prove_kit(&mut self, kit: PathBuf, cx: &mut Context<Self>) {
        self.leave_setup(cx);
        self.ask_across(json!({"op": "test-kit", "path": kit}), cx, move |this, r, cx| {
            this.setup_busy = false;
            let (title, proof) = match r {
                Ok(_) => ("The vault is ready", "The kit was opened again and restored a test file from storage by itself.".to_string()),
                Err(e) => ("The vault exists, but its kit did not pass", format!("{} Test it again under Settings before you rely on it.", ui::sentence(&e))),
            };
            this.dialogs.show(Modal::Note {
                title: title.into(),
                lines: vec![
                    format!("The recovery kit is at {}.", kit.display()),
                    proof,
                    "Keep it apart from this computer, with a second copy elsewhere. Without the kit and without an enrolled device nobody can restore the files, not the operator and not support.".into(),
                ],
            });
            this.load(cx);
        });
    }

    /// Asks for the answer of the owner device until there is one. A fault
    /// of the network ends nothing: the request lives until its time.
    pub(super) fn poll_pairing(&mut self, cx: &mut Context<Self>) {
        self.join_problem.clear();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let Ok(answer) = this.update(cx, |t, _| matches!(t.setup, Setup::Waiting { .. }).then(|| t.call(json!({"op": "pair-status"}), |r| r))) else { return };
                let Some(answer) = answer else { return };
                let Ok(r) = answer.await else { continue };
                let go_on = this.update(cx, |this, cx| {
                    // Canceled while the answer was under way.
                    if !matches!(this.setup, Setup::Waiting { .. }) {
                        return false;
                    }
                    let mut problem = String::new();
                    let over = this.join_ends > 0 && chrono::Local::now().timestamp() > this.join_ends;
                    let state = r.as_ref().map(|v| text(v, "state").to_string());
                    let waits = match state.as_deref() {
                        Ok("pending") => {
                            let v = r.as_ref().expect("an answer");
                            this.join_ends = v["expiresAt"].as_i64().unwrap_or(this.join_ends);
                            problem = v["problem"].as_str().map(ui::sentence).unwrap_or_default();
                            true
                        }
                        Ok("paired") => false,
                        Ok("rejected") => {
                            this.setup_error = "The owner device rejected this device.".into();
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

    pub(super) fn card(&self, t: Theme, title: &str, body: Vec<El>) -> El {
        // The margins centre the card while there is room; without it the
        // page scrolls.
        div().id("gate").size_full().overflow_y_scroll().p(px(16.)).flex().flex_col().items_center()
            .child(div().my_auto().flex_none().w_full().max_w(px(500.)).flex().flex_col().gap(px(14.))
                .child(div().px(px(2.)).flex().items_center().gap(px(8.))
                    .child(icon("vault", t.text))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Drive"))
                    .child(div().text_color(t.text_2).child(text(&self.status, "service").trim_start_matches("https://").to_string())))
                .child(
                    div()
                        .p(px(26.))
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(t.border)
                        .bg(t.surface)
                        .child(heading(title, 20.))
                        .children(body)
                        .when(!self.setup_error.is_empty(), |d| d.child(div().id("error").role(Role::Alert).aria_label(self.setup_error.clone()).text_color(t.failure).child(self.setup_error.clone()))),
                ))
            .into_any_element()
    }

    pub(super) fn gate(&mut self, t: Theme, cx: &mut Context<Self>) -> El {
        let line = |s: &str| div().text_color(t.text_2).child(s.to_string()).into_any_element();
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
                Setup::Choose => self.card(t, "Set up this computer", [vec![
                    line("Create a vault, or join the one you already have."),
                    line("The operator of the service sees your account, addresses, times and sizes. It never sees names, content, previews or keys."),
                    line("The protocol has not had its external review. Keep another copy of files you cannot replace."),
                    row()
                        .child(button(t, "create", "Create a new vault", Kind::Primary, true, cx.listener(|this, _, w, cx| this.begin(Setup::Create, w, cx))))
                        .child(button(t, "join", "Join an existing vault", Kind::Plain, true, cx.listener(|this, _, w, cx| this.begin(Setup::Join, w, cx))))
                        .into_any_element(),
                ], self.kept(t, cx)].into_iter().flatten().collect()),
                Setup::Waiting { code } => self.card(t, "Join your vault", vec![
                    line("On a device that owns the vault, open Devices and enter this code there."),
                    div().id("code").role(Role::Label).aria_label(code.clone()).py(px(14.)).rounded(px(6.)).bg(t.sunken).flex().justify_center()
                        .font_family("JetBrains Mono").text_size(px(20.)).child(code.clone()).into_any_element(),
                    line("The code proves that the service did not put another key in between, so copy it only from this screen."),
                    line(&if !self.join_problem.is_empty() {
                        format!("{} It asks again by itself.", self.join_problem)
                    } else if self.join_ends > 0 {
                        format!("Waiting for the owner device. The request ends {}.", ui::when(self.join_ends))
                    } else {
                        "Waiting for the owner device.".into()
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
                    let service = f.service.read(cx).text().trim().to_string();
                    let account = self.status["account"].clone();
                    let words = if self.signed_in(&service) {
                        "You are signed in.".to_string()
                    } else if account["waiting"] == true {
                        "Waiting for the browser.".into()
                    } else {
                        account["error"].as_str().map(ui::sentence).unwrap_or_else(|| "Signing in opens your browser. It identifies your account and never unlocks your files.".into())
                    };
                    self.card(t, if create { "Create a vault" } else { "Join your vault" }, vec![
                        self.field(t, "Address of the service", &f.service),
                        row()
                            .child(button(t, "sign-in", "Sign in", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.sign_in(service.clone(), cx))))
                            .child(div().flex_1().min_w(px(220.)).text_color(t.text_2).child(words))
                            .into_any_element(),
                        div().when(create, |d| d.child(self.field(t, "Name of the vault", &f.vault))).into_any_element(),
                        self.field(t, "Name of this computer", &f.device),
                        self.field(t, "Unlock passphrase for this computer, at least 10 characters", &f.pass),
                        self.field(t, "Repeat it", &f.again),
                        line(if create { "If you forget it and have no other device, only the recovery kit of the next step brings your files back." } else { "If you forget it, you join this computer again from your other device." }),
                        div().when(self.has_keyring(), |d| d.child(ui::check(t, "keyring", "Unlock when I sign in to this computer", self.keyring, cx.listener(|this, _, _, cx| {
                            this.keyring = !this.keyring;
                            cx.notify();
                        })))).into_any_element(),
                        line(if create { "Next you choose where to save the recovery kit. The new vault is then restored once with the kit alone to prove that it works." } else { "This computer then shows a code for you to type on the owner device." }),
                        row()
                            .child(button(t, "go", if self.setup_busy { "Working…" } else if create { "Save the kit and create" } else { "Show the code" }, Kind::Primary, !self.setup_busy, cx.listener(move |this, _, w, cx| this.enroll(create, w, cx))))
                            .child(button(t, "back", "Back", Kind::Plain, true, cx.listener(|this, _, _, cx| { this.leave_setup(cx); this.setup_error.clear(); cx.notify() })))
                            .into_any_element(),
                    ])
                }
            },
        }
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
