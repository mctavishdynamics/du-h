//! The check of every file that this computer has not verified yet. The
//! daemon runs it, so it goes on when the window closes; the window shows
//! how far it is, and what it found until the person closes that.

use super::*;

#[derive(Default)]
pub(super) struct Verifying {
    /// The run that went on while this window looked.
    seen: String,
    /// The run whose end was said.
    told: String,
    /// The run whose failures the person closed.
    closed: String,
    /// The end of a run with every file that failed; the state names some.
    found: Value,
}

/// How a run ended, without the names.
fn end_of(v: &Value) -> String {
    let n = |k: &str| v[k].as_u64().unwrap_or(0) as usize;
    let mut out = format!("{} checked", ui::plural(n("checked"), "file"));
    out += &match (n("checked"), n("failed")) {
        (0, _) => ".".into(),
        (_, 0) => ", all intact.".into(),
        (_, bad) => format!(", {bad} did not verify."),
    };
    match (n("left"), v["stopped"] == true) {
        (0, _) => {}
        (left, true) => out += &format!(" Stopped with {} left.", ui::plural(left, "file")),
        (left, false) => out += &format!(" {} could not be read and stay unverified.", ui::plural(left, "file")),
    }
    out
}

impl Drive {
    fn run(&self) -> &Value {
        &self.status["verification"]
    }

    /// Whether the vault offers the check. A daemon from before this has no
    /// word for it.
    pub(super) fn can_verify_all(&self) -> bool {
        let known = self.status.get("verification").is_some_and(|v| v.is_null() || v.is_object());
        self.view == View::Files && self.list.found.is_none() && self.online && known && self.run()["running"] != true && !self.runs("verify-all")
    }

    pub(super) fn verify_all(&mut self, cx: &mut Context<Self>) {
        if !self.can_verify_all() {
            return;
        }
        self.running.insert("verify-all".into());
        self.ask(json!({"op": "verify-all"}), cx, |this, r, cx| {
            this.running.remove("verify-all");
            match r {
                Ok(v) if v["all"] == 0 => {
                    this.verifying.told = text(&v, "run").into();
                    this.say("Every file is verified already.", cx);
                }
                Ok(v) => this.verifying.seen = text(&v, "run").into(),
                Err(e) => this.fail(&e, cx),
            }
        });
        cx.notify();
    }

    /// Takes in a new state: says how a run ended, and shows its marks.
    pub(super) fn follow_run(&mut self, old: &Value, cx: &mut Context<Self>) {
        let v = self.run().clone();
        let id = text(&v, "run").to_string();
        if id.is_empty() {
            return;
        }
        let before = &old["verification"];
        if v["running"] == true {
            self.verifying.seen = id;
            if before["run"] == v["run"] && before["failed"] != v["failed"] {
                self.load_folder(cx);
            }
            return;
        }
        if self.verifying.told == id {
            return;
        }
        self.verifying.told = id.clone();
        self.load_folder(cx);
        if v["failed"] == 0 {
            // A window that opens later has nothing to do about it.
            if self.verifying.seen == id && v["all"] != 0 {
                self.say(end_of(&v), cx);
            }
        } else if v["failures"].as_array().map(Vec::len) != v["failed"].as_u64().map(|n| n as usize) {
            self.ask(json!({"op": "verify-all-status"}), cx, |this, r, cx| {
                if let Ok(v) = r {
                    this.verifying.found = v;
                    cx.notify();
                }
            });
        }
    }

    /// The line of a run, and the files that did not verify in it.
    pub(super) fn verifying_bar(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let v = self.run();
        let failed = v["failed"].as_u64().unwrap_or(0);
        if v["running"] == true {
            let what = if v["waiting"] == true { "Verifying waits for the connection".into() } else { format!("Verifying {}", text(v, "path")) };
            let bad = if failed > 0 { format!(", {failed} did not verify") } else { String::new() };
            let far = format!("{} of {} checked{bad}", v["checked"], ui::plural(v["all"].as_u64().unwrap_or(0) as usize, "file"));
            let words = format!("{what}. {far}.");
            return Some(map::spot(div().id("verifying"), "verifying", words.clone()).role(Role::Status).aria_label(words).map(|d| banner_look(t, d))
                .child(div().flex_1().min_w(em(0.)).truncate().child(what))
                .child(div().flex_none().text_color(t.dim).child(far))
                .child(button(t, "verify-stop", "Stop", Kind::Plain, !self.runs("verify-stop"), cx.listener(|this, _, _, cx| {
                    this.running.insert("verify-stop".into());
                    this.ask(json!({"op": "verify-all-stop"}), cx, |this, r, cx| {
                        this.running.remove("verify-stop");
                        if let Err(e) = r { this.fail(&e, cx) }
                    });
                    cx.notify();
                })).aria_label("Stop verifying")).into_any_element());
        }
        let id = text(v, "run").to_string();
        if failed == 0 || self.verifying.closed == id {
            return None;
        }
        let whole = if self.verifying.found["run"] == v["run"] { &self.verifying.found } else { v };
        let words = end_of(v);
        let list = whole["failures"].as_array().into_iter().flatten().enumerate().map(|(i, f)| {
            let line = format!("{}: {}", text(f, "path"), ui::sentence(text(f, "problem")));
            map::spot(div().id(("unverified", i)), ("unverified", i), line.clone()).child(line)
        });
        Some(map::spot(div().id("verified"), "verified", words.clone()).role(Role::Alert).aria_label(words.clone()).map(|d| banner_look(t, d))
            .child(ui::lamp(t.failure))
            .child(div().flex_1().min_w(em(0.)).flex().flex_col().gap(em(4.))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(words))
                .child(div().id("unverified").max_h(em(120.)).overflow_y_scroll().flex().flex_col().children(list)))
            .child(button(t, "verified-close", "Close", Kind::Plain, true, cx.listener(move |this, _, _, cx| {
                this.verifying.closed = id.clone();
                cx.notify();
            }))).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::tests::*;
    use super::*;

    #[gpui::test]
    fn a_run_shows_stops_and_names_what_failed(cx: &mut gpui::TestAppContext) {
        let run = Arc::new(Mutex::new(Value::Null));
        let now = run.clone();
        let fake = Fake::start(move |r| match text(r, "op") {
            "status" => {
                let mut s = vault(r)?;
                s["verification"] = now.lock().unwrap().clone();
                Ok(s)
            }
            "verify-all" => {
                let v = json!({"run": "r1", "running": true, "stopped": false, "waiting": false, "path": "/a.txt", "checked": 0, "all": 3, "left": 3, "failed": 0, "failures": []});
                *now.lock().unwrap() = v.clone();
                Ok(v)
            }
            "verify-all-stop" => {
                let mut v = now.lock().unwrap();
                (v["running"], v["stopped"], v["checked"], v["left"], v["failed"]) = (json!(false), json!(true), json!(2), json!(1), json!(1));
                v["failures"] = json!([{"id": "a.txt", "path": "/a.txt", "problem": "a part is damaged"}]);
                Ok(json!({"stopped": true}))
            }
            _ => vault(r),
        });
        let (drive, cx) = fake.open(cx);
        opened(&drive, cx);
        press("Verify all unverified", cx);
        until("the run", &drive, cx, |d| d.run()["running"] == true);
        assert_eq!(spot("verifying", cx).label, "Verifying /a.txt. 0 of 3 files checked.");
        assert!(spots("Verify all unverified", cx).is_empty());
        press("verify-stop", cx);
        until("the end", &drive, cx, |d| d.run()["running"] == false);
        assert_eq!(spot("verified", cx).label, "2 files checked, 1 did not verify. Stopped with 1 file left.");
        assert!(spots("/a.txt: A part is damaged", cx).len() == 1 || spots("/a.txt: A part is damaged.", cx).len() == 1);
        press("verified-close", cx);
        assert!(spots("verified", cx).is_empty());
        assert_eq!(spots("Verify all unverified", cx).len(), 1);
    }
}
