//! The recovery kit: testing and renewing a saved one, and replacing the
//! recovery key when the kit was lost.

use super::*;

/// What the test of a kit read, in the words of the daemon.
pub(super) fn kit_note(answer: &Value) -> String {
    match text(answer, "note") {
        "" => "The kit opens this vault.".into(),
        note => note.into(),
    }
}

/// Stands for the refusal of a kit that has a passphrase, when none is given.
pub(super) const PROTECTED: &str = "the kit is protected";

impl Drive {
    /// Asks for a kit file and opens it for `use_`.
    pub(super) fn choose_kit(&mut self, use_: KitUse, cx: &mut Context<Self>) {
        let words = match use_ { KitUse::Test => "Test this kit", KitUse::Renew(_) => "Renew this kit", KitUse::Finish => "Open this kit", KitUse::Drill(_) => "Restore a sample with this kit" };
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(words.into()) });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(p))) => {
                    let path = p[0].clone();
                    let use_ = match use_ {
                        KitUse::Renew(_) => {
                            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                            KitUse::Renew(path.with_file_name(format!("{name}-renewed.txt")))
                        }
                        other => other,
                    };
                    this.open_kit(use_, path, None, cx);
                }
                Ok(Err(e)) => this.fail(&format!("the file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Hands the kit to the daemon. One with a passphrase of its own is
    /// asked for in a dialog, which then repeats the same.
    fn open_kit(&mut self, use_: KitUse, path: PathBuf, passphrase: Option<String>, cx: &mut Context<Self>) {
        let mut request = match &use_ {
            KitUse::Test => json!({"op": "test-kit", "path": path}),
            KitUse::Renew(out) => json!({"op": "refresh-kit", "path": path, "out": out}),
            KitUse::Finish => json!({"op": "recovery-key-finish", "path": path}),
            KitUse::Drill(name) => json!({"op": "drill", "kit": path, "name": name}),
        };
        let dialog = passphrase.is_some().then(|| self.dialogs.number()).flatten();
        if let Some(p) = passphrase {
            request["passphrase"] = json!(p);
        }
        if let Some(number) = dialog {
            self.dialogs.work(number);
        }
        let name = match use_ { KitUse::Test => "test-kit", KitUse::Renew(_) => "renew-kit", KitUse::Finish => "finish-kit", KitUse::Drill(_) => "drill" };
        self.running.insert(name.into());
        if use_ == KitUse::Finish {
            self.follow_cover(cx);
        }
        self.ask(request, cx, move |this, r, cx| {
            this.running.remove(name);
            let done = match (&r, &use_) {
                (Ok(v), KitUse::Test) => kit_note(v),
                (Ok(_), KitUse::Renew(out)) => format!("The new kit is at {}. Test it, then replace your copies with it.", out.display()),
                (Ok(_), KitUse::Finish) => "The new kit opens everything, and the old one nothing that comes from now on. Keep two copies of the new one.".into(),
                (Ok(_), KitUse::Drill(_)) => "The drill began. You can go on working; its result shows here.".into(),
                (Err(e), _) if e == PROTECTED && dialog.is_none() => {
                    this.dialogs.show(Modal::KitPass { use_, path });
                    return;
                }
                (Err(e), _) => {
                    // The dialog says why while it is open.
                    if !dialog.is_some_and(|n| this.dialogs.fail(n, ui::sentence(e))) {
                        this.fail(e, cx);
                    }
                    return this.load_recovery(cx);
                }
            };
            if let Some(n) = dialog {
                this.dialogs.close(n);
            }
            if use_ == KitUse::Finish {
                this.new_kit = None;
            }
            this.say(done, cx);
            this.load(cx);
        });
        cx.notify();
    }

    pub(super) fn kit_with_passphrase(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::KitPass { use_, path }) = self.dialogs.open().map(|o| &o.modal) else { return };
        let (use_, path) = (use_.clone(), path.clone());
        let pass = self.fields.kit.read(cx).text();
        if pass.is_empty() {
            return self.dialog_error("Type the passphrase of the kit.", cx);
        }
        self.open_kit(use_, path, Some(pass), cx);
    }

    // -- a new recovery key -----------------------------------------------------------

    /// What the daemon says of the recovery keys. Only an owner device has
    /// something to do there.
    pub(super) fn load_recovery(&mut self, cx: &mut Context<Self>) {
        if !self.owner() {
            return;
        }
        self.read(Reading::Recovery, json!({"op": "recovery-key"}), cx, |this, r, _| {
            if let Ok(v) = r {
                this.recovery = v;
            }
        });
    }

    /// Counts the keys while the history is covered.
    fn follow_cover(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let go_on = this.update(cx, |this, cx| {
                    let on = this.runs("finish-kit");
                    if on {
                        this.load_recovery(cx);
                    }
                    on
                });
                if !go_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// How far the new key covers the history, once that is known.
    pub(super) fn covered_words(&self) -> Option<String> {
        let (done, left) = (self.recovery["covered"].as_u64()?, self.recovery["outstanding"].as_u64()?);
        (self.recovery["step"] == "cover").then(|| format!("{done} of {} keys are covered.", done + left))
    }

    /// The button of the dialog: asks where the kit goes and makes it.
    pub(super) fn make_kit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (pass, again) = (self.fields.fresh.read(cx).text(), self.fields.repeat.read(cx).text());
        if pass != again {
            return self.refuse(&self.fields.repeat.clone(), "The two passphrases differ.", window, cx);
        }
        let Some(number) = self.dialogs.number() else { return };
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        let chosen = cx.prompt_for_new_path(Path::new(&home), Some("drive-recovery-kit-new.txt"));
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(out))) if this.dialogs.number() == Some(number) => {
                    this.dialogs.work(number);
                    let mut request = json!({"op": "recovery-key-begin", "out": out});
                    if !pass.is_empty() {
                        request["passphrase"] = json!(pass);
                    }
                    this.ask(request, cx, move |this, r, cx| match r {
                        Ok(_) => {
                            this.dialogs.close(number);
                            this.new_kit = Some(out);
                            this.load_recovery(cx);
                        }
                        Err(e) if !this.dialogs.fail(number, ui::sentence(&e)) => this.fail(&e, cx),
                        Err(_) => {}
                    });
                    cx.notify();
                }
                Ok(Err(e)) => this.dialog_error(&format!("The file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Opens the new kit from where it was saved, or asks for it.
    fn finish_kit(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.new_kit.clone() else { return self.choose_kit(KitUse::Finish, cx) };
        let at = path.clone();
        let there = cx.background_spawn(async move { at.is_file() });
        cx.spawn(async move |this, cx| {
            let there = there.await;
            this.update(cx, |this, cx| if there { this.open_kit(KitUse::Finish, path, None, cx) } else { this.choose_kit(KitUse::Finish, cx) }).ok();
        })
        .detach();
    }

    /// What the last test of the kit read, as the vault remembers it.
    fn read_words(&self) -> &str {
        Some(text(&self.vault, "recoveryNote")).filter(|n| !n.is_empty()).unwrap_or("The kit opens this vault.")
    }

    /// The recovery drill: a sample restored with a saved kit, without the
    /// service and without the keys of this computer.
    pub(super) fn drill_section(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let (d, last) = (&self.status["drill"], &self.status["drill"]["last"]);
        let mut body = vec![section("Recovery drill").into_any_element()];
        let running = d["running"] == true;
        if running {
            let bytes = d["bytes"].as_u64().unwrap_or(0);
            let far = if bytes == 0 { "The kit opens the storage and reads the history.".into() } else {
                format!("{} of {} are restored.", ui::size(d["bytesDone"].as_u64().unwrap_or(0)), ui::size(bytes))
            };
            body.push(standing(t, 2, Mark::Pending, "A recovery drill runs".into(), format!("{far} You can go on working. A lock ends it."), vec![
                button(t, "drill-stop", "Stop", Kind::Plain, !self.runs("drill-stop"), cx.listener(|this, _, _, cx| this.change("drill-stop", json!({"op": "drill-stop"}), "The drill is stopped, and what it restored is removed. It proved nothing.", cx))).into_any_element()]));
            return body;
        }
        let n = |k: &str| last[k].as_u64().unwrap_or(0);
        if !last.is_null() {
            let when = ui::time(n("at") as i64);
            body.push(if last["passed"] == true {
                let behind = if n("rootHead") < n("head") { format!(" That storage was behind: it ended at revision {} of {}.", n("rootHead"), n("head")) } else { String::new() };
                standing(t, 2, Mark::Filled, "The last recovery drill passed".into(), format!("{when}: the kit alone restored {} of {} files ({}) from {}, and they are what this computer verified. It is a sample; the other files were not read.{behind}",
                    n("files"), n("vaultFiles"), ui::size(n("bytes")), text(last, "path")), vec![])
            } else {
                let why: Vec<&str> = last["problems"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                standing(t, 2, Mark::Failed, "The last recovery drill failed".into(), format!("{when}, reading {}: {}. Until a drill passes, do not count on this kit together with this storage.", text(last, "path"), why.join("; ")), vec![])
            });
        }
        let words = "It restores a few files with a saved kit, straight from a read path of yours, compares them with what this computer verified, and removes them again. Do it once a year.";
        if self.access.is_empty() {
            body.push(line(t).child(two(t, "Practise the recovery".into(), format!("{words} It needs a read path to the storage that does not go through the service.")))
                .child(button(t, "drill-path", "Storage and copies", Kind::Plain, true, cx.listener(|this, _, _, cx| this.go(View::Storage, cx)))).into_any_element());
            return body;
        }
        let names: Vec<String> = self.access.iter().map(|p| text(p, "name").to_string()).collect();
        let several = names.len() > 1;
        let buttons = names.into_iter().enumerate().map(|(i, name)| {
            let label = if several { format!("Drill with {name}") } else { "Choose a kit".into() };
            button(t, format!("drill-{i}"), label, Kind::Plain, !self.runs("drill"), cx.listener(move |this, _, _, cx| this.choose_kit(KitUse::Drill(name.clone()), cx))).into_any_element()
        }).collect::<Vec<_>>();
        body.push(line(t).child(two(t, "Practise the recovery".into(), words.into())).children(buttons).into_any_element());
        body
    }

    /// The standing of recovery and what can be done about it.
    pub(super) fn recovery_section(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let step = text(&self.recovery, "step");
        let finishing = self.runs("finish-kit");
        if self.runs(setup::FIRST) {
            return vec![standing(t, 2, Mark::Pending, "The vault is not in the storage yet".into(), "The service has it and stores its first revision as soon as it can. Then this window asks you to open the kit. Until then, do not rely on it.".into(), Vec::new())];
        }
        if step == "replaced" {
            let give = button(t, "cancel-kit", "Forget it", Kind::Primary, self.online && !self.runs("cancel-kit"), cx.listener(|this, _, _, cx| {
                this.new_kit = None;
                this.change("cancel-kit", json!({"op": "recovery-key-cancel"}), "It is forgotten. Delete its file; the newer kit is the one that counts.", cx);
            }));
            return vec![standing(t, 2, Mark::Pending, "The kit that was begun here is void".into(), "Another device with full access replaced the recovery key meanwhile. The kit from there restores the files, and the file that was saved here opens nothing.".into(),
                vec![ui::unless(give, self.online, AWAY).into_any_element()])];
        }
        let calm = |on: bool| if on { Kind::Primary } else { Kind::Plain };
        if finishing || matches!(step, "test" | "cover") {
            let (title, words) = if finishing {
                ("The new kit takes over", match self.covered_words() {
                    Some(w) => format!("{w} This computer covers the history with the new key and then restores with it alone. You can go on working."),
                    None => "This computer opens the kit and looks at the history.".into(),
                })
            } else if step == "test" {
                ("The new kit was not opened yet", match &self.new_kit {
                    Some(p) => format!("It is at {}. Open it from there, so that you know the copy is good. Until then the vault keeps the old kit.", p.display()),
                    None => "Open the file that was saved. Until then the vault keeps the old kit.".into(),
                })
            } else {
                ("The new kit does not cover everything yet", format!("{} Open the new kit to go on where it stopped. The old kit works until then.", self.covered_words().unwrap_or_default()))
            };
            let may = self.online && !finishing;
            let mut actions = Vec::new();
            if step == "test" && !finishing {
                actions.push(button(t, "cancel-kit", "Give it up", Kind::Plain, self.online && !self.runs("cancel-kit"), cx.listener(|this, _, _, cx| {
                    this.new_kit = None;
                    this.change("cancel-kit", json!({"op": "recovery-key-cancel"}), "The vault keeps its present kit. The new file opens nothing; delete it.", cx);
                })).into_any_element());
            }
            actions.push(ui::unless(button(t, "finish-kit", if finishing { "Working…" } else if step == "test" { "Open the new kit" } else { "Go on" }, Kind::Primary, may, cx.listener(|this, _, _, cx| this.finish_kit(cx))),
                may, if finishing { "It is under way." } else { AWAY }).into_any_element());
            return vec![standing(t, 2, Mark::Pending, title.into(), words, actions)];
        }
        let (mark, title, words) = match text(&self.vault, "recovery") {
            "recovery-ready" if self.vault["recoveryRead"] == "independent" => (Mark::Filled, "Recovery is ready", "The kit alone restored a test file from the storage, without the service. Keep two copies of it in separate places.".into()),
            // Whether the storage alone gives the files is not known yet.
            "recovery-ready" => (Mark::Hollow, "The kit was opened and works", format!("{} {}", self.read_words(), if self.access.is_empty() {
                "Add a read path of your own, then test the kit again. Keep two copies of it in separate places."
            } else {
                "Test it again: this computer then reads your own read path with the kit alone."
            })),
            "kit-exported" => (Mark::Pending, "The recovery kit is not tested", "A kit was saved, but nobody knows yet whether it can restore your files. Choose the saved file to find out.".into()),
            _ => (Mark::Pending, "No recovery kit is saved", "If you lose this computer and have no other device, the files are lost. Make a kit and keep it in a safe place.".into()),
        };
        let none = !matches!(text(&self.vault, "recovery"), "recovery-ready" | "kit-exported");
        let may = |name: &str| self.online && !self.runs(name);
        let make = |label: &'static str, kind: Kind, cx: &mut Context<Self>| ui::unless(button(t, "new-kit", label, kind, self.online, cx.listener(|this, _, _, cx| {
            this.dialogs.show(Modal::NewKit);
            cx.notify();
        })), self.online, AWAY).into_any_element();
        let test = button(t, "test-kit", if self.runs("test-kit") { "Restoring a test file…" } else { "Test a saved kit" }, calm(mark != Mark::Filled && !none), may("test-kit"), cx.listener(|this, _, _, cx| this.choose_kit(KitUse::Test, cx))).into_any_element();
        let mut actions = vec![if none { make("Make a kit", Kind::Primary, cx) } else { test }];
        if mark == Mark::Hollow && self.access.is_empty() {
            actions.insert(0, button(t, "kit-path", "Storage and copies", Kind::Plain, true, cx.listener(|this, _, _, cx| this.go(View::Storage, cx))).into_any_element());
        }
        let mut body = vec![standing(t, 2, mark, title.into(), words, actions)];
        if !none {
            body.push(line(t).child(two(t, "Renew a saved kit".into(), "After the storage moved. The new file has the same key and the present storage locations; the old one keeps working.".into()))
                .child(button(t, "renew-kit", if self.runs("renew-kit") { "Renewing…" } else { "Renew" }, Kind::Plain, may("renew-kit"), cx.listener(|this, _, _, cx| this.choose_kit(KitUse::Renew(PathBuf::new()), cx)))).into_any_element());
            body.push(line(t).child(two(t, "Replace a lost kit".into(), "When it was lost or somebody saw it. It gets a new key, and the old kit opens nothing that comes after.".into()))
                .child(make("Replace", Kind::Plain, cx)).into_any_element());
        }
        body
    }
}
