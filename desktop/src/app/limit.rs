//! How many earlier versions of its files the vault keeps. A new rule is
//! first only looked at; one button sets and confirms what was shown.

use super::*;

/// The rule in words.
pub(super) fn rule_words(rule: &Value) -> String {
    let n = rule["n"].as_u64().unwrap_or(0) as usize;
    match text(rule, "keep") {
        "last" if n == 1 => "Only the current version of each file stays.".into(),
        "last" => format!("The last {} of each file stay.", ui::plural(n, "version")),
        "days" => format!("An earlier version stays for {} after another one replaced it.", ui::plural(n, "day")),
        _ => "Every version of every file stays.".into(),
    }
}

impl Drive {
    /// Reads the rule, for the pages that name it.
    pub(super) fn load_limit(&mut self, cx: &mut Context<Self>) {
        if self.owner() {
            self.read(Reading::Limit, json!({"op": "version-limit"}), cx, |this, r, _| {
                if let Ok(v) = r {
                    this.limit = v;
                }
            });
        }
    }

    /// Opens the dialog: at the choice, or at what a rule that waits would
    /// take.
    pub(super) fn ask_limit(&mut self, cx: &mut Context<Self>) {
        self.running.insert("limit".into());
        self.ask(json!({"op": "version-limit"}), cx, |this, r, cx| {
            this.running.remove("limit");
            match r {
                Ok(v) => {
                    this.limit = v.clone();
                    let n = v["rule"]["n"].as_u64().map(|n| n.to_string()).unwrap_or_default();
                    this.fields.limit.update(cx, |f, cx| f.set(&n, None, cx));
                    let keep = Some(text(&v["rule"], "keep")).filter(|k| !k.is_empty()).unwrap_or("all").to_string();
                    this.dialogs.show(Modal::VersionLimit { keep, shown: (v["waits"] == true).then_some(v) });
                }
                Err(e) => this.fail(&e, cx),
            }
        });
        cx.notify();
    }

    /// The rule that the dialog has now.
    fn picked_rule(&self, cx: &App) -> Result<Value, &'static str> {
        let Some(Modal::VersionLimit { keep, .. }) = self.dialogs.open().map(|o| &o.modal) else { return Err("") };
        if keep == "all" {
            return Ok(json!({"keep": "all"}));
        }
        match self.fields.limit.read(cx).text().trim().parse::<u64>() {
            Ok(n) if (1..=100_000).contains(&n) => Ok(json!({"keep": keep, "n": n})),
            _ => Err("Type a number from 1 to 100000."),
        }
    }

    fn limit_shows(&mut self, number: u64, v: Value) {
        if self.dialogs.number() != Some(number) {
            return;
        }
        self.dialogs.fail(number, String::new());
        if let Some(dialogs::Open { modal: Modal::VersionLimit { shown, .. }, .. }) = self.dialogs.open_mut() {
            *shown = Some(v);
        }
        self.dialog_scroll = ScrollHandle::new();
    }

    /// Asks what the chosen rule would take. That changes nothing. To keep
    /// all needs no question.
    pub(super) fn look_at_limit(&mut self, cx: &mut Context<Self>) {
        if matches!(self.dialogs.open().map(|o| &o.modal), Some(Modal::VersionLimit { shown: Some(_), .. })) {
            // What deletes waits for its own button.
            return;
        }
        let mut request = match self.picked_rule(cx) {
            Ok(r) => r,
            Err(why) => return self.dialog_error(why, cx),
        };
        if request["keep"] == "all" {
            request["op"] = json!("set-version-limit");
            return self.change_in(request, "Every version stays from now on.", cx);
        }
        let Some(number) = self.dialogs.number() else { return };
        request["op"] = json!("version-limit");
        self.dialogs.work(number);
        self.ask(request, cx, move |this, r, cx| match r {
            Ok(v) => this.limit_shows(number, v),
            Err(e) if !this.dialogs.fail(number, ui::sentence(&e)) => this.fail(&e, cx),
            Err(_) => {}
        });
        cx.notify();
    }

    /// Sets the rule that was looked at and confirms it. When the vault
    /// would lose something else than what was shown, it shows that first.
    fn confirm_limit(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.dialogs.open().filter(|o| !o.busy) else { return };
        let Modal::VersionLimit { shown: Some(shown), .. } = &o.modal else { return };
        let (number, shown) = (o.number, shown.clone());
        if let Some(id) = shown["rule"]["id"].as_str() {
            return self.finish_limit(id.to_string(), cx);
        }
        let mut request = json!({"op": "set-version-limit"});
        for k in ["keep", "n"] {
            request[k] = shown["rule"][k].clone();
        }
        self.dialogs.work(number);
        self.ask(request, cx, move |this, r, cx| match r {
            Ok(v) => {
                let same = ["versions", "files", "bytes", "list"].iter().all(|k| v[*k] == shown[*k]);
                match v["rule"]["id"].as_str().map(str::to_string) {
                    Some(id) if same && this.dialogs.number() == Some(number) => this.finish_limit(id, cx),
                    _ => {
                        this.limit_shows(number, v);
                        this.dialogs.fail(number, "The vault changed meanwhile. This is what would go now.".into());
                    }
                }
            }
            Err(e) if !this.dialogs.fail(number, ui::sentence(&e)) => this.fail(&e, cx),
            Err(_) => {}
        });
        cx.notify();
    }

    fn finish_limit(&mut self, id: String, cx: &mut Context<Self>) {
        self.change_in(json!({"op": "confirm-version-limit", "id": id}), "The rule holds from now on. The storage is freed later, with a cleanup.", cx);
    }

    /// The line of the settings.
    pub(super) fn limit_line(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let waits = self.limit["waits"] == true;
        let words = rule_words(&self.limit["rule"]) + if waits { " This rule waits for you and deletes nothing yet." } else { "" };
        line(t).child(map::spot(two(t, "Earlier versions".into(), words.clone()).id("limit-words"), "limit-words", words))
            .child(ui::unless(button(t, "version-limit", if waits { "Look at it" } else { "Change" }, Kind::Plain, self.online && !self.runs("limit"), cx.listener(|this, _, _, cx| this.ask_limit(cx))), self.online, AWAY)).into_any_element()
    }

    pub(super) fn limit_dialog(&self, t: Theme, keep: &str, shown: Option<&Value>, busy: bool, cx: &mut Context<Self>) -> (String, Vec<El>, Vec<El>) {
        let p = |s: String| div().child(s).into_any_element();
        let dim = |s: String| div().text_color(t.text_2).child(s).into_any_element();
        let cancel = |label: &'static str, cx: &mut Context<Self>| button(t, "modal-cancel", label, Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx))).into_any_element();
        let Some(v) = shown else {
            let mut body = Vec::new();
            for (id, k, label) in [("keep-all", "all", "Keep every version"), ("keep-last", "last", "Keep the newest versions of each file"), ("keep-days", "days", "Keep an earlier version for some days")] {
                body.push(ui::choice(t, id, label, keep == k, cx.listener(move |this, _, w, cx| {
                    if let Some(dialogs::Open { modal: Modal::VersionLimit { keep, .. }, error, .. }) = this.dialogs.open_mut() {
                        *keep = k.into();
                        error.clear();
                    }
                    if k != "all" {
                        let to = this.fields.limit.read(cx).focus_handle_of();
                        w.focus(&to, cx);
                    }
                    cx.notify();
                })).into_any_element());
            }
            if keep != "all" {
                body.push(self.field(t, if keep == "last" { "How many versions, with the current one" } else { "How many days after another version replaced it" }, &self.fields.limit));
            }
            body.push(dim("The current version always stays, and so does all that is in the trash. Next you see what would go.".into()));
            let label = match (busy, keep) { (true, _) => "Looking…", (_, "all") => "Keep all", _ => "Show what would go" };
            return ("Earlier versions".into(), body, vec![cancel("Cancel", cx), button(t, "modal-ok", label, Kind::Primary, !busy, cx.listener(|this, _, w, cx| this.finish_dialog(w, cx))).into_any_element()]);
        };
        let n = v["versions"].as_u64().unwrap_or(0) as usize;
        let files = v["files"].as_u64().unwrap_or(0) as usize;
        let mut body = vec![p(rule_words(&v["rule"]))];
        // The words come before the list, which can be long.
        if n > 0 {
            body.push(p("What you confirm now goes at once and cannot be undone.".into()));
        }
        if let Some(days) = v["staysDays"].as_u64() {
            body.push(dim(format!("Later the daily cleanup applies the rule by itself; each version then stays at least {} after it was replaced.", ui::plural(days as usize, "day"))));
        }
        if n == 0 {
            body.push(p("No version is beyond this rule now.".into()));
        } else {
            body.push(p(format!("{} of {} would go for good now, {} in all:", ui::plural(n, "earlier version"), ui::plural(files, "file"), ui::size(v["bytes"].as_u64().unwrap_or(0)))));
            let list = v["list"].as_array().cloned().unwrap_or_default();
            for (i, f) in list.iter().enumerate() {
                let words = format!("{}: {}, {}", text(f, "path"), ui::plural(f["versions"].as_array().map_or(0, Vec::len), "version"), ui::size(f["bytes"].as_u64().unwrap_or(0)));
                body.push(map::spot(div().id(("gone", i)), ("gone", i), words.clone()).role(Role::Label).aria_label(words.clone()).text_color(t.text_2).child(words).into_any_element());
            }
            if files > list.len() {
                body.push(dim(format!("and {}", ui::plural(files - list.len(), "more file"))));
            }
        }
        let label = match (busy, n) { (true, _) => "Working…".into(), (_, 0) => "Set this rule".into(), _ => format!("Delete {} for good", ui::plural(n, "version")) };
        let back = button(t, "limit-back", "Change the rule", Kind::Plain, !busy, cx.listener(|this, _, _, cx| {
            if let Some(dialogs::Open { modal: Modal::VersionLimit { shown, .. }, error, .. }) = this.dialogs.open_mut() {
                *shown = None;
                error.clear();
            }
            cx.notify();
        })).into_any_element();
        ("Earlier versions".into(), body, vec![cancel("Not now", cx), back, button(t, "modal-ok", label, if n > 0 { Kind::Danger } else { Kind::Primary }, !busy, cx.listener(|this, _, _, cx| this.confirm_limit(cx))).into_any_element()])
    }
}
