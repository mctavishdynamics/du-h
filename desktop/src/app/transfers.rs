//! The transfers and their limits.

use super::*;

impl Drive {
    /// Sets the limits that the two fields show; an empty one is none.
    pub(super) fn set_limits(&mut self, cx: &mut Context<Self>) {
        let mut request = json!({"op": "limits"});
        for (f, name) in [(self.fields.send.clone(), "upload"), (self.fields.receive.clone(), "download")] {
            let t = f.read(cx).text().trim().replace(',', ".");
            request[name] = match t.parse::<f64>() {
                _ if t.is_empty() => Value::Null,
                Ok(n) if n.is_finite() && n > 0. => json!((n * 1e6) as u64),
                _ => return self.say(format!("{t} is not a number of megabytes per second."), cx),
            };
        }
        self.ask(request, cx, |this, r, cx| match r {
            Ok(_) => this.say("The limits are set.", cx),
            Err(e) => this.fail(&e, cx),
        });
    }

    /// Pauses, resumes or cancels one job.
    pub(super) fn job_op(what: &'static str, id: i64, cx: &mut Context<Self>) -> Handler {
        Box::new(cx.listener(move |this, _, _, cx| {
            this.ask(json!({"op": what, "job": id}), cx, |this, r, cx| {
                if let Err(e) = r {
                    this.fail(&e, cx)
                }
            })
        }))
    }

    pub(super) fn prioritize(id: i64, to: i64, cx: &mut Context<Self>) -> Handler {
        Box::new(cx.listener(move |this, _, _, cx| {
            this.ask(json!({"op": "priority", "job": id, "priority": to}), cx, |this, r, cx| {
                if let Err(e) = r {
                    this.fail(&e, cx)
                }
            })
        }))
    }

    pub(super) fn transfers(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let live = self.jobs.iter().any(|j| matches!(text(j, "state"), "queued" | "preparing" | "transferring" | "waitingForNetwork"));
        let paused = self.jobs.iter().any(|j| text(j, "state") == "paused");
        let mut actions = Vec::new();
        if live {
            actions.push(button(t, "pause-all", "Pause all", Kind::Plain, true, cx.listener(|this, _, _, cx| this.ask(json!({"op": "pause"}), cx, |_, _, _| {}))).into_any_element());
        }
        if paused {
            actions.push(button(t, "resume-all", "Resume all", Kind::Plain, true, cx.listener(|this, _, _, cx| this.ask(json!({"op": "resume"}), cx, |_, _, _| {}))).into_any_element());
        }
        let mut body: Vec<El> = Vec::new();
        if self.jobs.is_empty() {
            body.push(empty(t, "No transfers", "Drop files into a folder to upload them. What moves shows here, with the reason when it stops.").into_any_element());
        }
        // What needs the owner first, then what moves, then what ended.
        let group = |j: &Value| match text(j, "state") { "blocked" | "failed" => 0, "complete" | "canceled" => 2, _ => 1 };
        let mut jobs: Vec<&Value> = self.jobs.iter().collect();
        jobs.sort_by_key(|j| group(j));
        let mut last = usize::MAX;
        for j in jobs {
            let g = group(j);
            if g != last {
                body.push(if last == usize::MAX { div() } else { div().pt(px(18.)) }.child(heading(["Needs you", "In progress", "Finished"][g], 13.)).into_any_element());
                last = g;
            }
            let id = j["job"].as_i64().unwrap_or(0);
            let s = text(j, "state").to_string();
            let (size, done) = (j["size"].as_u64().unwrap_or(0), j["confirmedBytes"].as_u64().unwrap_or(0));
            let part = if s == "complete" { 1. } else if size > 0 { (done as f32 / size as f32).min(1.) } else { 0. };
            let color = match s.as_str() { "failed" => t.failure, "blocked" | "waitingForNetwork" => t.pending, _ => t.text_2 };
            let word = match s.as_str() {
                "waitingForNetwork" => "Waiting for network".into(), "blocked" => "Needs you".into(), other => ui::sentence(other),
            };
            let reason = text(j, "reason");
            let mut note = if reason.is_empty() { word } else { format!("{word}: {reason}") };
            let speed = j["bytesPerSecond"].as_u64().unwrap_or(0);
            if s == "transferring" && speed > 0 {
                note += &format!(", {} per second, {} left", ui::size(speed), ui::lasts(size.saturating_sub(done) / speed));
            }
            let first = j["priority"].as_i64().unwrap_or(0);
            if first != 0 && !matches!(s.as_str(), "complete" | "canceled" | "failed") {
                note += if first > 0 { ". Goes first" } else { ". Goes last" };
            }
            let name = j["name"].as_str().unwrap_or("Locked transfer").to_string();
            let op = |what: &'static str, cx: &mut Context<Self>| Self::job_op(what, id, cx);
            body.push(line(t)
                .when(g == 2, |d| d.min_h(px(36.)).py(px(3.)))
                .child(icon(if text(j, "direction") == "upload" { "upload" } else { "download" }, if g == 2 { t.text_2 } else { t.text }))
                .child(if g == 2 {
                    div().flex_1().min_w(px(0.)).flex().items_center().gap(px(10.)).child(div().truncate().child(name.clone())).child(div().flex_none().text_size(px(12.)).text_color(color).child(note))
                } else {
                    div().flex_1().min_w(px(0.)).flex().flex_col().child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(name.clone())).child(div().text_size(px(12.)).text_color(color).child(note))
                })
                .when(g != 2 && s != "failed", |d| d.child(div().w(px(150.)).h(px(4.)).rounded(px(2.)).bg(t.press()).child(div().h_full().rounded(px(2.)).bg(t.accent).w(gpui::relative(part)))))
                .child(div().w(px(150.)).flex().justify_end().text_color(t.text_2).child(if part > 0. && part < 1. { format!("{} of {}", ui::size(done), ui::size(size)) } else { ui::size(size) }))
                .child(div().w(px(150.)).flex().justify_end().gap(px(4.))
                    .when(!matches!(s.as_str(), "complete" | "canceled" | "failed" | "publishing") && self.jobs.len() > 1, |d| {
                        let set = |to: i64, cx: &mut Context<Self>| Self::prioritize(id, to, cx);
                        d.when(first < 1, |d| d.child(button(t, ("first", id as usize), "↑", Kind::Quiet, true, set(first + 1, cx)).aria_label(format!("{name} goes earlier")).px(px(6.))))
                            .when(first > -1, |d| d.child(button(t, ("later", id as usize), "↓", Kind::Quiet, true, set(first - 1, cx)).aria_label(format!("{name} goes later")).px(px(6.))))
                    })
                    .when(matches!(s.as_str(), "queued" | "preparing" | "transferring" | "waitingForNetwork"), |d| d.child(icon_button(t, ("pause", id as usize), "pause", format!("Pause {name}"), op("pause", cx))))
                    .when(s == "paused", |d| d.child(icon_button(t, ("resume", id as usize), "play", format!("Resume {name}"), op("resume", cx))))
                    .when(s == "blocked", |d| d.child(button(t, ("retry", id as usize), "Try again", Kind::Plain, true, op("resume", cx))))
                    .when(!matches!(s.as_str(), "complete" | "canceled" | "failed" | "publishing"), |d| d.child(icon_button(t, ("cancel", id as usize), "close", format!("Cancel {name}"), op("cancel", cx)))))
                .into_any_element());
        }
        if live {
            body.push(div().text_color(t.text_2).text_size(px(12.)).child("Transfers go on when you close this window.").into_any_element());
        }
        body.push(self.limits(t, cx));
        self.page(t, "Transfers", actions, body, cx)
    }

    pub(super) fn limits(&self, t: Theme, cx: &mut Context<Self>) -> El {
        div().pt(px(12.)).flex().flex_col().gap(px(8.))
            .child(heading("Speed limits", 13.))
            .child(row().items_end()
                .child(div().w(px(220.)).child(self.field(t, "Most to send, in MB per second", &self.fields.send)))
                .child(div().w(px(220.)).child(self.field(t, "Most to receive, in MB per second", &self.fields.receive)))
                .child(button(t, "limits", "Set", Kind::Plain, true, cx.listener(|this, _, _, cx| this.set_limits(cx)))))
            .into_any_element()
    }
}

/// A limit as the fields show it.
pub(super) fn megabytes(n: u64) -> String {
    let t = format!("{:.3}", n as f64 / 1e6);
    t.trim_end_matches('0').trim_end_matches('.').to_string()
}
