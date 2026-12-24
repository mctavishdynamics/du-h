//! Where the vault is stored, the read paths and the deletion plans.

use super::*;

impl Drive {
    /// Checks one read path or all of them. It may take minutes and holds
    /// up nothing else.
    pub(super) fn check_access(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.running.insert("access".into());
        let mut request = json!({"op": "access-check"});
        if let Some(name) = &name {
            request["name"] = json!(name);
        }
        let one = name.is_some();
        self.ask(request, cx, move |this, r, cx| {
            this.running.remove("access");
            match r {
                Ok(v) => {
                    let bad = v["checks"].as_array().is_some_and(|c| c.iter().any(|c| c["lastCheck"]["passed"] != true));
                    this.say(match (bad, one) {
                        (true, _) => "A check failed. The details are below.",
                        (_, true) => "The read path is added and passed its check.",
                        _ => "Every read path passed.",
                    }, cx);
                }
                Err(e) => this.fail(&e, cx),
            }
            this.load_evidence(cx);
        });
        cx.notify();
    }

    pub(super) fn storage_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let targets = self.coverage["targets"].as_array().cloned().unwrap_or_default();
        let mut body: Vec<El> = Vec::new();
        if targets.is_empty() {
            body.push(div().text_color(t.text_2).child("The service has not yet said where the vault is stored.").into_any_element());
        } else {
            let (mark, title, words) = copies(&targets);
            body.push(standing(t, 4, mark, title, words, vec![]));
            body.push(section("Where the vault is stored").into_any_element());
        }
        for x in &targets {
            let lag = x["lag"].as_u64().unwrap_or(0) as usize;
            let role = match text(x, "role") { "primary" => "main copy", "root" => "recovery root", _ => "second copy" };
            let mut note = if lag == 0 { format!("Holds everything up to revision {}", x["covered"]) } else { format!("{} behind", ui::plural(lag, "revision")) };
            if let Some(e) = x["lastError"].as_str() {
                note += &format!(". {e}");
            }
            if let Some(since) = x["failingSince"].as_i64() {
                note += &format!(". The service cannot reach it since {}", ui::when(since));
            }
            let c = &x["check"];
            let lost = c["lost"].as_u64().unwrap_or(0) as usize;
            if let Some(at) = c["at"].as_i64().filter(|_| c["checked"] != 0) {
                note += &format!(". Checked {}: ", ui::when(at));
                note += &match (lost, c["repaired"].as_u64().unwrap_or(0) as usize) {
                    (0, 0) => format!("{} intact", ui::plural(c["checked"].as_u64().unwrap_or(0) as usize, "object")),
                    (0, n) => format!("{} repaired", ui::plural(n, "damaged object")),
                    (n, _) => format!("{} missing or damaged, and no copy has them", ui::plural(n, "object")),
                };
            }
            let bad = lost > 0 || !x["failingSince"].is_null();
            body.push(line(t).child(two(t, format!("{} ({role})", text(x, "targetId")), note).when(bad, |d| d.text_color(t.failure))).into_any_element());
        }
        body.push(row().pt(px(18.)).child(div().flex_1().child(heading("Your own read paths", 13.)))
            .child(button(t, "check", if self.runs("access") { "Checking…" } else { "Check now" }, Kind::Plain, !self.runs("access") && !self.access.is_empty(), cx.listener(|this, _, _, cx| this.check_access(None, cx))))
            .child(button(t, "add-access", "Add", Kind::Plain, true, cx.listener(|this, _, _, cx| {
                let f = &this.fields;
                for f in [&f.source, &f.endpoint, &f.region] {
                    f.update(cx, |f, cx| f.clear(cx));
                }
                this.dialogs.show(Modal::AddAccess);
                cx.notify();
            }))).into_any_element());
        body.push(div().text_color(t.text_2).child("A read path reaches the storage without the service. This computer checks it every week; the service never learns about it. Only such a check makes a file independently recoverable.").into_any_element());
        for (i, a) in self.access.iter().enumerate() {
            let c = &a["lastCheck"];
            let name = text(a, "name").to_string();
            let (note, bad) = if c.is_null() { ("Not checked yet".to_string(), false) } else if c["passed"] == true {
                (format!("Passed {}: everything up to revision {}, {} objects read", ui::when(c["at"].as_i64().unwrap_or(0)), c["covered"], c["sampled"]), false)
            } else {
                (format!("Failed {}: {}", ui::when(c["at"].as_i64().unwrap_or(0)), c["problem"].as_str().unwrap_or("an object is missing or damaged")), true)
            };
            body.push(line(t).child(two(t, text(a, "source").to_string(), note).when(bad, |d| d.text_color(t.failure)))
                .child(button(t, ("drop-access", i), "Remove", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.change(format!("drop-{name}"), json!({"op": "access-remove", "name": name}), "Removed.", cx))))
                .into_any_element());
        }
        if self.owner() {
            body.push(row().pt(px(18.)).child(div().flex_1().child(heading("Deletion plans", 13.)))
                .child(button(t, "plan", "Plan a cleanup", Kind::Plain, self.online && !self.runs("plan"), cx.listener(|this, _, _, cx| {
                    this.running.insert("plan".into());
                    cx.notify();
                    // First what it would delete, which changes nothing.
                    this.ask(json!({"op": "gc-plan", "expireTrash": true, "preview": true}), cx, |this, r, cx| {
                        this.running.remove("plan");
                        match r {
                            Ok(v) if v["preview"] != true => this.fail("this computer runs an older daemon; restart it first", cx),
                            Ok(v) if v["expiring"].as_array().is_none_or(Vec::is_empty) && v["objects"].as_u64().unwrap_or(0) == 0 => this.say("Nothing to delete.", cx),
                            Ok(v) => this.dialogs.show(Modal::Cleanup(v)),
                            Err(e) => this.fail(&e, cx),
                        }
                        cx.notify();
                    });
                }))).into_any_element());
            body.push(div().text_color(t.text_2).child("A cleanup deletes what was in the trash for 30 days for good, and frees its storage after a waiting period.").into_any_element());
            if let Some(at) = self.plans["automatic"]["at"].as_i64() {
                body.push(div().text_color(t.text_2).child(format!("This computer looks once a day by itself, last {}.", ui::when(at))).into_any_element());
            }
            if let Some(why) = &self.unread {
                body.push(div().child(why.clone()).into_any_element());
            } else if self.plans["plans"].as_array().is_none_or(|p| p.is_empty()) {
                body.push(div().child("Nothing is planned for deletion.").into_any_element());
            }
            if let Some(h) = self.plans["halted"].as_str() {
                body.push(div().text_color(t.pending).child(ui::sentence(h)).into_any_element());
            }
            for (i, p) in self.plans["plans"].as_array().into_iter().flatten().enumerate() {
                let n = p["report"]["delete"].as_array().map_or(0, Vec::len);
                let s = text(p, "state");
                let id = text(p, "planId").to_string();
                body.push(line(t).child(two(t, format!("{}, {} ({s})", ui::plural(n, "object"), ui::size(p["report"]["bytes"].as_u64().unwrap_or(0))),
                    if s == "pending" { format!("Runs {}", ui::when(p["executeAfter"].as_i64().unwrap_or(0))) } else { text(p, "reason").into() }))
                    .when(matches!(s, "pending" | "stale"), |d| d.child(button(t, ("plan", i), "Cancel", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.change(format!("cancel-{id}"), json!({"op": "gc-cancel", "plan": id}), "The plan was canceled.", cx)))))
                    .into_any_element());
            }
        }
        self.page(t, "Storage and copies", vec![], body, cx)
    }
}

/// What the owner has to know first about the copies: a problem before a
/// count, and the count is what the service says.
fn copies(all: &[Value]) -> (Mark, String, String) {
    let lag = |x: &Value| x["lag"].as_u64().unwrap_or(0);
    let lost = |x: &&Value| x["check"]["lost"].as_u64().unwrap_or(0) > 0;
    let away = |x: &&Value| !x["failingSince"].is_null() || !x["lastError"].is_null();
    if let Some(x) = all.iter().find(lost) {
        return (Mark::Failed, format!("{} misses data that no copy has", text(x, "targetId")), "Keep every device that still has the files. The details are below.".into());
    }
    if let Some(x) = all.iter().find(away) {
        return (Mark::Failed, format!("{} cannot be reached", text(x, "targetId")), "Copying goes on by itself when it answers.".into());
    }
    if all.len() == 1 {
        return (Mark::Pending, "There is only one copy".into(), "If this storage is lost, the files are lost with it. Add a second storage target in the configuration of the service.".into());
    }
    if let Some(x) = all.iter().find(|x| lag(x) > 0) {
        return (Mark::Pending, format!("{} is catching up", text(x, "targetId")), format!("{} still to be copied.", ui::plural(lag(x) as usize, "revision")));
    }
    (Mark::Filled, format!("{} places hold the whole vault", all.len()), "This is what the service says. Your own read paths below check it without the service.".into())
}
