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
            let (mark, title, words) = copies(&targets, &self.coverage["placement"], self.account.now["hosted"] == true);
            body.push(standing(t, 4, mark, title, words, vec![]));
            body.extend(self.space(t));
            body.push(section("Where the vault is stored").into_any_element());
        }
        for x in &targets {
            let lag = x["lag"].as_u64().unwrap_or(0) as usize;
            let role = match text(x, "role") { "primary" => "main copy", "root" => "recovery root", "customer" => "yours", _ => "second copy" };
            let kind = match text(x, "kind") { "server-local" => ", on the server", "s3" => ", S3 storage", _ => "" };
            let state = text(x, "state");
            let mut note = if state == "read-only" { "It keeps what it has and gets nothing new".to_string() } else if matches!(state, "draining" | "retired") {
                if x["drain"]["done"] == true { "Everything on it is elsewhere now; the operator can retire it".to_string() } else { format!("It is being emptied: {}", x["drain"]["why"].as_str().unwrap_or("the service did not look yet")) }
            } else if x["partial"] == true { "Holds a part of the files; the others are elsewhere".to_string() } else if lag == 0 { format!("Holds everything up to revision {}", x["covered"]) } else { format!("{} behind, {} to copy", ui::plural(lag, "revision"), ui::size(x["pendingBytes"].as_u64().unwrap_or(0))) };
            if let Some(n) = x["stored"]["objects"].as_u64() {
                note += &format!(". {} in {}", ui::size(x["stored"]["bytes"].as_u64().unwrap_or(0)), ui::plural(n as usize, "object"));
            }
            if text(x, "role") != "customer" {
                note += &provider(&x["report"]);
            }
            for q in x["quotas"].as_array().into_iter().flatten() {
                let what = match text(q, "kind") { "data" => "files", "staging" => "unfinished uploads", _ => "previews" };
                note += &format!(". Room for {what}: {} of {} used", ui::size(q["usedBytes"].as_u64().unwrap_or(0)), ui::size(q["limitBytes"].as_u64().unwrap_or(0)));
            }
            if let Some(e) = x["lastError"].as_str() {
                note += &format!(". {}", ui::sentence(e).trim_end_matches('.'));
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
            if let Some(n) = x["missing"].as_u64().filter(|n| *n > 0) {
                note += &format!(". Lacks {} that no other place can give", ui::plural(n as usize, "object"));
            }
            if let Some(free) = x["space"]["freeBytes"].as_u64() {
                note += &format!(". {} of {} free on it", ui::size(free), ui::size(x["space"]["totalBytes"].as_u64().unwrap_or(0)));
            }
            let bad = lost > 0 || !x["failingSince"].is_null() || x["missing"].as_u64().unwrap_or(0) > 0;
            body.push(line(t).child(two(t, format!("{} ({role}{kind})", called(x)), note).when(bad, |d| d.text_color(t.failure))).into_any_element());
        }
        if let Some((bad, words)) = backup(&self.coverage["databaseBackup"]) {
            let id = map::spot(div().id("backup"), "backup", words.clone());
            body.push(id.role(Role::Label).aria_label(words.clone()).text_size(em(12.)).text_color(if bad { t.pending } else { t.text_2 }).child(words).into_any_element());
        }
        body.push(row().pt(em(18.)).child(div().flex_1().child(heading("Your own read paths", 13.)))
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
            let (note, bad) = if c["passed"] == true && c["missing"].as_u64() > Some(0) {
                (format!("Read {}: it holds a part of the files, {} objects are not in it", ui::when(c["at"].as_i64().unwrap_or(0)), c["missing"]), false)
            } else if c.is_null() { ("Not checked yet".to_string(), false) } else if c["passed"] == true {
                (format!("Passed {}: everything up to revision {}, {} objects read", ui::when(c["at"].as_i64().unwrap_or(0)), c["covered"], c["sampled"]), false)
            } else {
                (format!("Failed {}: {}", ui::when(c["at"].as_i64().unwrap_or(0)), c["problem"].as_str().unwrap_or("an object is missing or damaged")), true)
            };
            body.push(line(t).child(two(t, text(a, "source").to_string(), note).when(bad, |d| d.text_color(t.failure)))
                .child(button(t, ("drop-access", i), "Remove", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.change(format!("drop-{name}"), json!({"op": "access-remove", "name": name}), "Removed.", cx))))
                .into_any_element());
        }
        if let Some(at) = self.together["at"].as_i64() {
            let c = &self.together;
            let (words, bad) = if c["passed"] == true && c["missing"] == 0 {
                (format!("All read paths together have everything up to revision {}, checked {}.", c["covered"], ui::when(at)), false)
            } else {
                (format!("All read paths together do not have everything, checked {}: {}", ui::when(at), c["problem"].as_str().map_or_else(|| format!("{} objects are missing. Add a read path for each storage.", c["missing"]), ui::sentence)), true)
            };
            let id = map::spot(div().id("together"), "together", words.clone());
            body.push(id.role(Role::Label).aria_label(words.clone()).text_color(if bad { t.pending } else { t.text_2 }).child(words).into_any_element());
        }
        if self.owner() {
            body.push(row().pt(em(18.)).child(div().flex_1().child(heading("Cleanup", 13.)))
                .child(button(t, "plan", "Clean up", Kind::Plain, self.online && !self.runs("plan"), cx.listener(|this, _, _, cx| {
                    this.running.insert("plan".into());
                    cx.notify();
                    // First what it would delete, which changes nothing.
                    this.ask(json!({"op": "gc-plan", "expireTrash": true, "preview": true}), cx, |this, r, cx| {
                        this.running.remove("plan");
                        match r {
                            Ok(v) if v["preview"] != true => this.fail("this computer runs an older daemon; restart it first", cx),
                            Ok(v) if v["expiring"].as_array().is_none_or(Vec::is_empty) && v["objects"].as_u64().unwrap_or(0) == 0 && v["versions"].as_u64().unwrap_or(0) == 0 => this.say("Nothing to free.", cx),
                            Ok(v) => this.dialogs.show(Modal::Cleanup(v)),
                            Err(e) => this.fail(&e, cx),
                        }
                        cx.notify();
                    });
                }))).into_any_element());
            body.push(div().text_color(t.text_2).child("What you delete for good leaves the storage with a cleanup, after a waiting period. What was in the trash for 30 days goes with it.").into_any_element());
            if self.limit["waits"] == true || self.limit.is_null() && self.plans["automatic"]["limitWaits"] == true {
                body.push(notice(t, "A rule for earlier versions waits for you", "It deletes nothing before you looked at what would go and confirmed it.", vec![
                    button(t, "limit-waits", "Look at it", Kind::Plain, self.online && !self.runs("limit"), cx.listener(|this, _, _, cx| this.ask_limit(cx))).into_any_element()]));
            }
            if let Some(at) = self.plans["automatic"]["at"].as_i64() {
                body.push(div().text_color(t.text_2).child(format!("This computer looks once a day by itself, last {}.", ui::when(at))).into_any_element());
            }
            if let Some(why) = &self.unread {
                body.push(div().child(why.clone()).into_any_element());
            } else if !self.plans["halted"].is_null() || self.plans["plans"].as_array().is_some_and(|p| !p.is_empty()) {
                body.push(section("Planned deletions").into_any_element());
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

/// The backup of the database of the service, in one line, and whether it
/// needs somebody.
fn backup(b: &Value) -> Option<(bool, String)> {
    let safe = "Without it no file is lost, but a repair of the service takes longer.";
    let at = |key: &str| b[key].as_i64().map(ui::when);
    if let Some(why) = b["testProblem"].as_str() {
        return Some((true, format!("Database backup: the last restore test failed ({why}). {safe}")));
    }
    Some(match b["state"].as_str()? {
        "good" => (false, format!("Database backup: works, last {}{}.", at("at").unwrap_or("today".into()), at("testedAt").map(|w| format!("; a restore was tested {w}")).unwrap_or_default())),
        "late" => (true, format!("Database backup: late{}. Its operator should look at the backup. {safe}", at("at").map(|w| format!(", the last one is from {w}")).unwrap_or_default())),
        "off" => (true, format!("Database backup: off. The operator turns it on in the deployment. {safe}")),
        _ => (false, format!("Database backup: not known; the service heard of none. {safe}")),
    })
}

/// What the vault takes of its quota: used, held for uploads that are not
/// finished, and all of it. Each file counts once, not once for each copy.
pub(super) fn usage(coverage: &Value) -> Option<(u64, u64, u64)> {
    let of = |key: &str| coverage["usage"][key].as_u64();
    Some((of("usedBytes")?, of("reservedBytes").unwrap_or(0), of("quotaBytes").filter(|q| *q > 0)?))
}

/// The part of the space that is taken.
pub(super) fn filled(coverage: &Value) -> Option<f64> {
    usage(coverage).map(|(used, held, all)| ((used + held) as f64 / all as f64).min(1.))
}

impl Drive {
    fn space(&self, t: Theme) -> Vec<El> {
        let (Some((used, held, all)), Some(part)) = (usage(&self.coverage), filled(&self.coverage)) else { return Vec::new() };
        let words = format!("{} of {} used", ui::size(used), ui::size(all));
        let held_words = if held > 0 { format!(", {} held for uploads that are not finished", ui::size(held)) } else { String::new() };
        vec![section("Space").into_any_element(), div().flex().flex_col().gap(em(6.))
            .child(map::spot(div().id("space"), "space", words.clone()).role(Role::Meter).aria_label("Space used").aria_value(words.clone()).aria_numeric_value((part * 100.).round()).aria_min_numeric_value(0.).aria_max_numeric_value(100.)
                .flex().flex_col().gap(em(6.)).child(words)
                .child(div().w_full().max_w(em(420.)).h(em(6.)).rounded(em(3.)).bg(t.press())
                    .child(div().h_full().min_w(em(3.)).rounded(em(3.)).bg(if part >= TIGHT { t.pending } else { t.accent }).w(gpui::relative(part as f32)))))
            .child(div().text_size(em(12.)).text_color(t.text_2).child(format!("{} free{held_words}. Second copies do not count.", ui::size(all.saturating_sub(used + held))))).into_any_element()]
    }
}

/// From here on the sidebar says it too.
pub(super) const TIGHT: f64 = 0.8;

/// The name of a place. That of the storage of an account says nothing.
fn called(x: &Value) -> &str {
    if text(x, "role") == "customer" { "Your own storage" } else { text(x, "targetId") }
}

/// What the owner has to know first about the copies: a problem before a
/// count, and the count is what the service says.
pub(super) fn copies(all: &[Value], placement: &Value, hosted: bool) -> (Mark, String, String) {
    let lag = |x: &Value| x["lag"].as_u64().unwrap_or(0);
    let lost = |x: &&Value| x["check"]["lost"].as_u64().unwrap_or(0) > 0 || x["missing"].as_u64().unwrap_or(0) > 0;
    let away = |x: &&Value| !x["failingSince"].is_null() || !x["lastError"].is_null();
    if let Some(x) = all.iter().find(lost) {
        return (Mark::Failed, format!("{} misses data that no copy has", called(x)), "Keep every device that still has the files. The details are below.".into());
    }
    if let Some(x) = all.iter().find(away) {
        let full = all.iter().filter(|x| lag(x) == 0 && !away(x) && !lost(x)).count();
        let others = if full > 0 { format!("{} everything. ", if full == 1 { "1 other place holds".into() } else { format!("{full} other places hold") }) } else { String::new() };
        return (Mark::Failed, format!("{} cannot be reached", called(x)), format!("{others}Copying goes on by itself when it answers."));
    }
    if let Some(x) = all.iter().find(|x| matches!(text(x, "state"), "draining" | "retired")) {
        let done = x["drain"]["done"] == true;
        return (if done { Mark::Filled } else { Mark::Pending }, format!("{} {}", called(x), if done { "can go" } else { "is being emptied" }), if done { "Everything on it is elsewhere now. The operator sets its state to retired.".into() } else { format!("Do not remove it yet: {}.", x["drain"]["why"].as_str().unwrap_or("the service did not look yet")) });
    }
    let all: Vec<&Value> = all.iter().filter(|x| text(x, "state") != "read-only").collect();
    let number = |key: &str| placement[key].as_u64().unwrap_or(0);
    if number("shortObjects") > 0 && (placement["spread"] == true || all.iter().any(|x| x["partial"] == true)) {
        return (Mark::Pending, format!("{} still {} a copy", ui::plural(number("shortObjects") as usize, "object"), if number("shortObjects") == 1 { "lacks" } else { "lack" }), format!("Each should be at {}. {} are still to be copied.", ui::plural(number("copies") as usize, "place"), ui::size(number("shortBytes"))));
    }
    if placement["spread"] == true {
        let one = number("copies") < 2;
        return (if one { Mark::Pending } else { Mark::Filled }, if one { "There is only one copy of each object".into() } else { format!("Each object is at {} of {} places", number("copies"), all.len()) }, "To get everything back without the service you need every place that holds a part.".into());
    }
    // The provider is one operator, however many disks it has.
    if hosted && !all.iter().any(|x| text(x, "role") == "customer") {
        return (Mark::Pending, "The vault depends on the service alone".into(), "Only the provider has the files. In the settings you give it a storage of your own, or take the files along.".into());
    }
    if all.len() == 1 {
        return (Mark::Pending, "There is only one copy".into(), "If this storage is lost, the files are lost with it. Add a second storage target in the configuration of the service.".into());
    }
    if let Some(x) = all.iter().find(|x| lag(x) > 0) {
        return (Mark::Pending, format!("{} is catching up", called(x)), format!("{} and {} are still to be copied.", ui::plural(lag(x) as usize, "revision"), ui::size(x["pendingBytes"].as_u64().unwrap_or(0))));
    }
    (Mark::Filled, format!("{} places hold the whole vault", all.len()), "This is what the service says. Your own read paths below check it without the service.".into())
}

/// What the tests of the provider found.
fn provider(r: &Value) -> String {
    let Some(at) = r["at"].as_i64() else { return ". Its provider was not tested".into() };
    let mut out = format!(". Provider tested {}: it {}", ui::when(at), if r["fit"] == true { "has what the service needs" } else { "lacks something that the service needs" });
    for (result, word) in [("no", "Not there"), ("untested", "Not tested")] {
        let all = r["flags"].as_array().into_iter().flatten();
        let names: Vec<&str> = all.filter(|f| f["result"] == result).map(|f| text(f, "name")).collect();
        if !names.is_empty() {
            out += &format!(". {word}: {}", names.join(", "));
        }
    }
    out
}
