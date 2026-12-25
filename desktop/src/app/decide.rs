//! The page while the history of the vault cannot be shown as the present
//! one: it forks, it lost its end, or a record is damaged. Nothing of the
//! vault shows beside it, and only an owner device decides.

use super::*;

/// A revision with the start of its digest, as every device shows it.
fn head_words(h: &Value) -> String {
    format!("Revision {} ({})", h["revision"], text(h, "digest").get(..12).unwrap_or(""))
}

/// The end as one line, to carry to another device.
fn head_line(h: &Value) -> String {
    format!("{} {}", h["revision"], text(h, "digest"))
}

/// What another device showed, as `head_line` writes it.
fn parse_head(s: &str) -> Option<Value> {
    let mut words = s.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty());
    let revision = words.find_map(|w| w.parse::<u64>().ok().filter(|_| w.len() < 20))?;
    let digest = words.find(|w| w.len() == 64 && w.chars().all(|c| c.is_ascii_hexdigit()))?;
    Some(json!({"revision": revision, "digest": digest.to_lowercase()}))
}

impl Drive {
    /// Reads what there is to decide.
    pub(super) fn load_history(&mut self, cx: &mut Context<Self>) {
        self.history_failed.clear();
        self.read(Reading::History, json!({"op": "history"}), cx, |this, r, _| match r {
            Ok(v) => this.history = v,
            Err(e) => this.history_failed = ui::sentence(&e),
        });
        cx.notify();
    }

    /// Looks again, for the case that the operator brought the end back.
    fn look_again(&mut self, cx: &mut Context<Self>) {
        self.running.insert("look-again".into());
        self.ask(json!({"op": "refresh"}), cx, |this, _, cx| {
            this.running.remove("look-again");
            if this.undecided() {
                this.load_history(cx);
            }
        });
        cx.notify();
    }

    fn ask_decision(&mut self, keep: Value, lost: Value, confirm: String, gone: String, cx: &mut Context<Self>) {
        self.fields.confirm.update(cx, |f, cx| f.set("", None, cx));
        self.dialogs.show(Modal::Decide { keep, lost, confirm, gone });
        cx.notify();
    }

    pub(super) fn decision(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let h = &self.history;
        let owner = h["owner"] == true;
        let dim = |s: String| div().text_color(t.dim).child(s).into_any_element();
        let copy = |id: &'static str, what: String, cx: &mut Context<Self>| button(t, id, "Copy it", Kind::Plain, true, cx.listener(move |this, _, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(what.clone()));
            this.say("The revision and its digest are copied.", cx);
        }));
        let last = &h["last"];
        let tone = t.warning;
        let mut body: Vec<El> = Vec::new();
        let title = match text(h, "kind") {
            "lost" => {
                let c = &h["choices"][0];
                let keep = c["keep"]["revision"].as_u64().unwrap_or(0);
                let end = last["revision"].as_u64().unwrap_or(0);
                body.push(div().child(format!("This computer verified revision {end}{}. The service now ends at revision {keep}, so {} missing.",
                    h["lastVerifiedAt"].as_i64().filter(|a| *a > 0).map(|a| format!(" on {}", ui::time(a))).unwrap_or_default(),
                    if end > keep + 1 { format!("the revisions {} to {end} are", keep + 1) } else { format!("revision {end} is") })).into_any_element());
                body.push(dim("Do not decide in a hurry. If the operator can bring the missing end back, wait and look again: nothing is written until then.".into()));
                "The history of this vault lost its end"
            }
            "fork" => {
                body.push(div().child(format!("After revision {} two devices went on without each other, or somebody changed the service. Only one of these ends can be the history of the vault.", h["forkPoint"])).into_any_element());
                "The history of this vault splits"
            }
            "repair" => {
                let bad = &h["bad"];
                let who = bad["label"].as_str().map(|l| format!("; {l} wrote it")).unwrap_or_default();
                body.push(div().child(format!("Revision {} is not one that a device of this vault may write{who}. The vault shows what was before it.", bad["revision"])).into_any_element());
                if let Some(why) = bad["reason"].as_str() {
                    body.push(div().text_size(em(12.)).text_color(t.dim).child(format!("{}.", ui::sentence(why).trim_end_matches('.'))).into_any_element());
                }
                "This history cannot be trusted"
            }
            // Damaged or missing records: there is no end to choose.
            _ => {
                body.push(div().child(format!("{}.", ui::sentence(text(&self.status, "securityWarning")).trim_start_matches("Security warning: ").trim_end_matches('.'))).into_any_element());
                if !self.history_failed.is_empty() {
                    body.push(dim(format!("The history could not be read: {}", self.history_failed)));
                }
                "This history cannot be trusted"
            }
        };
        if !h.is_null() || !self.history_failed.is_empty() {
            body.push(dim("Do not trust this service until you know why. Ask its operator, and keep every device that still has the files.".into()));
        }
        if let Some(first) = body.first_mut() {
            let words = std::mem::replace(first, div().into_any_element());
            *first = div().flex().items_start().gap(em(10.)).child(div().flex_none().pt(em(2.)).child(icon("warn", tone))).child(div().flex_1().min_w(em(0.)).child(words)).into_any_element();
        }
        for (i, c) in h["choices"].as_array().into_iter().flatten().enumerate() {
            let keep = &c["keep"];
            let revisions: Vec<&Value> = c["revisions"].as_array().into_iter().flatten().collect();
            let mut names: Vec<&str> = revisions.iter().flat_map(|r| r["names"].as_array().into_iter().flatten()).filter_map(Value::as_str).collect();
            let more = names.len().saturating_sub(4);
            names.truncate(4);
            let mut devices: Vec<&str> = revisions.iter().map(|r| text(r, "device").get(..8).unwrap_or("")).collect();
            devices.dedup();
            let mut list = vec![("Ends with", head_words(keep))];
            if let Some(at) = revisions.last().and_then(|r| r["createdAt"].as_i64()) {
                list.push(("Written", ui::when(at)));
            }
            if !devices.is_empty() {
                list.push(("By device", devices.join(", ")));
            }
            if !names.is_empty() {
                list.push(("Names in it", format!("{}{}", names.join(", "), if more > 0 { format!(" and {more} more") } else { String::new() })));
            }
            if c["hasLast"] == true {
                list.push(("This computer", "Verified this one last".into()));
            }
            let label = |d: &Value| d["label"].as_str().map_or_else(|| text(d, "device").get(..8).unwrap_or("").to_string(), str::to_string);
            let removes: Vec<String> = c["removes"].as_array().into_iter().flatten().map(|d| label(d) + if d["owner"] == true { ", a device with full access" } else { "" }).collect();
            if !removes.is_empty() {
                list.push(("Removes", removes.join("; ")));
            }
            let refused = c["refused"].as_str().map(|r| format!("{}.", ui::sentence(r).trim_end_matches('.')));
            let (keep, confirm) = (keep.clone(), text(c, "confirm").to_string());
            let gone = c["abandon"].as_array().into_iter().flatten().map(|a| a["revision"].to_string()).collect::<Vec<_>>().join(" and ");
            let fork = text(h, "kind") == "fork";
            body.push(div().p(em(12.)).flex().flex_col().gap(em(8.)).rounded(em(4.)).border_1().border_color(t.edge)
                .child(facts(t, list))
                .when_some(refused.clone(), |d, why| d.child(trouble(t.pending, format!("Not possible: {why}"))))
                .when(owner, |d| d.child(row().child(button(t, ("keep", i), if fork { "Keep this one…".to_string() } else { format!("Go on from revision {}…", keep["revision"]) }, Kind::Plain, refused.is_none(),
                    cx.listener(move |this, _, _, cx| this.ask_decision(keep.clone(), Value::Null, confirm.clone(), gone.clone(), cx))))))
                .into_any_element());
        }
        if !h.is_null() && !owner {
            body.push(div().child("Only a device with full access decides. Open Settings there, choose Another device warns, and paste what this computer verified last:").into_any_element());
            body.push(row().child(div().id("last-head").role(Role::Label).aria_label(head_line(last)).flex_1().min_w(em(0.)).p(em(8.)).rounded(em(4.)).border_1().border_color(t.edge).bg(t.well).font_family("JetBrains Mono").text_size(em(12.)).child(head_line(last)))
                .child(copy("copy-head", head_line(last), cx)).into_any_element());
        }
        body.push(row()
            .child(button(t, "look-again", if self.runs("look-again") { "Looking…" } else { "Look again" }, Kind::Primary, !self.runs("look-again"), cx.listener(|this, _, _, cx| this.look_again(cx))))
            .child(button(t, "decision-lock", "Lock", Kind::Plain, true, cx.listener(|this, _, w, cx| this.ask_lock(w, cx)))).into_any_element());
        self.card(t, title, body)
    }

    /// The page while a newer version of the app has changed the vault. What
    /// this one would show or say of it may be wrong.
    pub(super) fn update_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let dim = |s: &str| div().text_color(t.dim).child(s.to_string()).into_any_element();
        self.card(t, "Update this app", vec![
            div().child("A newer version of the app has changed this vault, and this one cannot read that.").into_any_element(),
            dim("Nothing is wrong with the vault, and nothing is lost. Install the newest version of the drive on this computer. Its transfers wait and go on after that."),
            row()
                .child(button(t, "look-again", if self.runs("look-again") { "Looking…" } else { "Look again" }, Kind::Primary, !self.runs("look-again"), cx.listener(|this, _, _, cx| this.look_again(cx))))
                .child(button(t, "decision-lock", "Lock", Kind::Plain, true, cx.listener(|this, _, w, cx| this.ask_lock(w, cx)))).into_any_element(),
        ])
    }

    /// The confirmation: what is given up, and the words that say so.
    pub(super) fn decide_dialog(&self, t: Theme, keep: &Value, confirm: &str, gone: &str, busy: bool, cx: &mut Context<Self>) -> (String, Vec<El>, Vec<El>) {
        let typed = self.fields.confirm.read(cx).text().trim() == confirm;
        (format!("Go on from revision {}?", keep["revision"]), vec![
            div().child(format!("The history that ends with revision {gone} is given up. What was changed only there is no longer in the vault, on every device.")).into_any_element(),
            div().text_color(t.dim).child("Its records are kept and the recovery reader still lists them. It cannot be taken back.").into_any_element(),
            self.field(t, &format!("Type {confirm} to confirm"), &self.fields.confirm),
        ], vec![
            button(t, "modal-cancel", "Cancel", Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx))).into_any_element(),
            ui::unless(button(t, "modal-ok", if busy { "Signing…" } else { "Give it up" }, Kind::Danger, typed && !busy, cx.listener(|this, _, _, cx| this.decide(cx))), typed, "Type the words first.").into_any_element(),
        ])
    }

    fn decide(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.dialogs.open().filter(|o| !o.busy) else { return };
        let Modal::Decide { keep, lost, .. } = &o.modal else { return };
        let mut request = json!({"op": "history-resolve", "keep": keep["digest"], "confirm": self.fields.confirm.read(cx).text().trim()});
        if !lost.is_null() {
            request["lost"] = lost.clone();
        }
        let done = format!("The vault goes on from revision {}.", keep["revision"]);
        let number = o.number;
        self.dialogs.work(number);
        self.ask(request, cx, move |this, r, cx| match r {
            Ok(_) => {
                this.dialogs.close(number);
                this.history = Value::Null;
                this.status["securityWarning"] = Value::Null;
                this.load(cx);
                this.load_evidence(cx);
                this.say(done, cx);
            }
            Err(e) => {
                if !this.dialogs.fail(number, ui::sentence(&e)) {
                    this.fail(&e, cx);
                }
                this.load_history(cx);
            }
        });
        cx.notify();
    }

    /// On an owner device whose own history is in order: the end that only
    /// another device saw.
    pub(super) fn name_lost_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(number) = self.dialogs.number() else { return };
        let Some(lost) = parse_head(&self.fields.end.read(cx).text()) else {
            let f = self.fields.end.clone();
            return self.refuse(&f, "Paste the revision and the whole digest.", window, cx);
        };
        self.dialogs.work(number);
        self.ask(json!({"op": "history"}), cx, move |this, r, cx| match r {
            Ok(v) if v["owner"] != true => _ = this.dialogs.fail(number, "Only a device with full access decides.".into()),
            Ok(v) if v["kind"] != "none" => _ = this.dialogs.fail(number, "This computer has a decision of its own to make first.".into()),
            Ok(v) => {
                this.dialogs.close(number);
                let confirm = format!("abandon {}", lost["revision"]);
                let gone = lost["revision"].to_string();
                this.ask_decision(v["last"].clone(), lost, confirm, gone, cx);
            }
            Err(e) => _ = this.dialogs.fail(number, ui::sentence(&e)),
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_end_is_read_as_another_device_shows_it() {
        let digest = "ab".repeat(32);
        let head = json!({"revision": 41, "digest": digest});
        assert_eq!(parse_head(&head_line(&head)), Some(head.clone()));
        assert_eq!(parse_head(&format!("  Revision 41 ({})\n", digest.to_uppercase())), Some(head));
        assert_eq!(parse_head(&format!("41 {}", &digest[..60])), None);
        assert_eq!(parse_head(&digest), None);
        assert_eq!(parse_head(""), None);
    }
}
