//! The transfers and their limits.

use super::*;

/// Downloads that were started together.
pub(super) struct Batch {
    left: Vec<i64>,
    done: usize,
    folder: PathBuf,
    first: PathBuf,
    /// The one file opens with its program once it is there.
    opens: bool,
}

pub(super) fn is_ended(j: &Value) -> bool {
    matches!(text(j, "state"), "complete" | "canceled" | "failed")
}

/// Whether a job goes on by itself, so that its row changes soon.
pub(super) fn moves(j: &Value) -> bool {
    matches!(text(j, "state"), "queued" | "preparing" | "transferring" | "waitingForNetwork" | "publishing")
}

/// Where a download is on this computer.
fn file_of(j: &Value) -> PathBuf {
    j["file"].as_str().map_or_else(|| Path::new(text(j, "dest")).join(text(j, "name")), PathBuf::from)
}

/// The group of a row: what needs the owner, what moves, what ended.
fn group(j: &Value) -> usize {
    match text(j, "state") { "blocked" | "failed" => 0, "complete" | "canceled" => 2, _ => 1 }
}

/// A path as an address for another program.
fn address(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = "file://".to_string();
    for b in path.as_os_str().as_bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
            _ => out += &format!("%{b:02X}"),
        }
    }
    out
}

/// Asks the file manager of the session to select the file.
fn show_items(path: &Path) -> zbus::Result<()> {
    let bus = zbus::blocking::Connection::session()?;
    let what = (vec![address(path)], "");
    bus.call_method(Some("org.freedesktop.FileManager1"), "/org/freedesktop/FileManager1", Some("org.freedesktop.FileManager1"), "ShowItems", &what)?;
    Ok(())
}

impl Drive {
    /// Takes the new list of jobs, and says when downloads have ended.
    pub(super) fn got_jobs(&mut self, jobs: Vec<Value>, cx: &mut Context<Self>) {
        self.jobs = jobs;
        self.list.transfers(&self.jobs);
        let ended: Vec<Value> = self.jobs.iter().filter(|j| is_ended(j)).cloned().collect();
        let mut batches = std::mem::take(&mut self.batches);
        batches.retain_mut(|b| {
            for j in &ended {
                let Some(at) = b.left.iter().position(|id| j["job"] == *id) else { continue };
                b.left.remove(at);
                if text(j, "state") == "complete" {
                    b.done += 1;
                    b.first = file_of(j);
                } else if b.opens && text(j, "state") == "failed" {
                    self.fail(&format!("{} did not open: {}", text(j, "name"), text(j, "reason")), cx);
                }
            }
            if !b.left.is_empty() || b.done == 0 {
                return !b.left.is_empty();
            }
            if b.opens {
                cx.open_with_system(&b.first);
            } else {
                let place = b.folder.file_name().map_or_else(|| b.folder.display().to_string(), |n| n.to_string_lossy().into_owned());
                let what = if b.done == 1 { b.first.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() + " is" } else { format!("{} files are", b.done) };
                self.say(format!("{what} in {place}."), cx);
                self.toast_shows = Some(b.first.clone());
            }
            false
        });
        // What opened or was said may have begun another one.
        batches.append(&mut self.batches);
        self.batches = batches;
    }

    /// Asks where to and downloads there. Each of `what` names a file by
    /// its path, or by its identifier and a version.
    pub(super) fn download_these(&mut self, what: Vec<Value>, cx: &mut Context<Self>) {
        if what.is_empty() {
            return;
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Download here".into()) });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(dir))) => {
                    let folder = dir[0].clone();
                    for item in &what {
                        let mut request = item.clone();
                        request["op"] = json!("download");
                        request["dest"] = json!(folder);
                        let folder = folder.clone();
                        this.ask(request, cx, move |this, r, cx| match r {
                            // A folder answers with a job for each file.
                            Ok(v) => {
                                let ids: Vec<i64> = v["jobs"].as_array().map_or_else(|| v["job"].as_i64().into_iter().collect(), |a| a.iter().filter_map(|x| x.as_i64().or(x["job"].as_i64())).collect());
                                match this.batches.iter_mut().find(|b| !b.opens && b.folder == folder) {
                                    Some(b) => b.left.extend(ids),
                                    None => this.batches.push(Batch { left: ids, done: 0, first: folder.clone(), folder, opens: false }),
                                }
                            }
                            Err(e) => this.fail(&e, cx),
                        });
                    }
                    this.say("Downloading. A file that exists there is never replaced.", cx);
                }
                Ok(Err(e)) => this.fail(&format!("the file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Opens a verified copy of a file with the program of this computer.
    /// The daemon keeps the copy in a private folder and removes it.
    pub(super) fn open_copy(&mut self, e: &Value, cx: &mut Context<Self>) {
        if !self.online {
            return self.say(AWAY, cx);
        }
        let name = text(e, "name").to_string();
        let words = format!("Opening a read-only copy of {name}.");
        self.ask(json!({"op": "open", "id": e["id"]}), cx, move |this, r, cx| match r {
            Ok(v) => {
                let file = PathBuf::from(text(&v, "file"));
                this.batches.push(Batch { left: v["job"].as_i64().into_iter().collect(), done: 0, folder: file.clone(), first: file, opens: true });
                this.say(words, cx);
            }
            Err(e) => this.fail(&e, cx),
        });
    }

    /// Shows a file in the file manager, or its folder where that cannot
    /// select one.
    pub(super) fn show_in_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let (tx, rx) = futures_channel::oneshot::channel();
        let asked = path.clone();
        let _ = std::thread::Builder::new().name("show".into()).spawn(move || {
            let _ = tx.send(!cfg!(test) && show_items(&asked).is_ok());
        });
        cx.spawn(async move |this, cx| {
            if !rx.await.unwrap_or(false) {
                this.update(cx, |_, cx| cx.open_with_system(path.parent().unwrap_or(&path))).ok();
            }
        })
        .detach();
    }

    /// Opens the dialog with the present limits in its fields.
    pub(super) fn ask_limits(&mut self, cx: &mut Context<Self>) {
        for (f, name) in [(&self.fields.send, "upload"), (&self.fields.receive, "download")] {
            let shown = self.status["limits"][name].as_u64().map_or(String::new(), megabytes);
            f.update(cx, |f, cx| f.set(&shown, None, cx));
        }
        self.dialogs.show(Modal::Limits);
        cx.notify();
    }

    /// The present limits in one line.
    pub(super) fn limit_words(&self) -> String {
        let one = |name: &str, what: &str| self.status["limits"][name].as_u64().map(|n| format!("{what} at most {} MB per second", megabytes(n)));
        match (one("upload", "sends"), one("download", "receives")) {
            (None, None) => "This computer sends and receives without a limit.".into(),
            (a, b) => format!("This computer {}.", [a, b].into_iter().flatten().collect::<Vec<_>>().join(" and ")),
        }
    }

    /// Sets the limits that the two fields show; an empty one is none.
    pub(super) fn set_limits(&mut self, cx: &mut Context<Self>) {
        let mut request = json!({"op": "limits"});
        for (f, name) in [(self.fields.send.clone(), "upload"), (self.fields.receive.clone(), "download")] {
            let t = f.read(cx).text().trim().replace(',', ".");
            request[name] = match t.parse::<f64>() {
                _ if t.is_empty() => Value::Null,
                Ok(n) if n.is_finite() && n > 0. => json!((n * 1e6) as u64),
                _ => return self.dialog_error(&format!("{t} is not a number of megabytes per second."), cx),
            };
        }
        self.change_in(request, "The limits are set.", cx);
    }

    /// An operation on one job, or on all of them without `id`.
    fn on_job(&mut self, what: &'static str, id: Option<i64>, cx: &mut Context<Self>) {
        let mut request = json!({"op": what});
        if let Some(id) = id {
            request["job"] = json!(id);
        }
        if what == "forget-jobs" {
            self.batches.retain_mut(|b| {
                b.left.retain(|x| id != Some(*x));
                !b.left.is_empty()
            });
        }
        self.ask(request, cx, |this, r, cx| {
            if let Err(e) = r {
                this.fail(&e, cx)
            }
        });
    }

    pub(super) fn job_op(what: &'static str, id: i64, cx: &mut Context<Self>) -> Handler {
        Box::new(cx.listener(move |this, _, _, cx| this.on_job(what, Some(id), cx)))
    }

    /// Gives a waiting upload another place or rule; it goes on with the
    /// parts that are there already.
    fn redirect(id: i64, how: Value, cx: &mut Context<Self>) -> Handler {
        Box::new(cx.listener(move |this, _, _, cx| {
            let mut request = how.clone();
            request["op"] = json!("redirect");
            request["job"] = json!(id);
            this.ask(request, cx, |this, r, cx| {
                if let Err(e) = r {
                    this.fail(&e, cx)
                }
            })
        }))
    }

    fn prioritize(id: i64, to: i64, cx: &mut Context<Self>) -> Handler {
        Box::new(cx.listener(move |this, _, _, cx| {
            this.ask(json!({"op": "priority", "job": id, "priority": to}), cx, |this, r, cx| {
                if let Err(e) = r {
                    this.fail(&e, cx)
                }
            })
        }))
    }

    pub(super) fn transfers(&mut self, t: Theme, cx: &mut Context<Self>) -> El {
        let any = |f: fn(&Value) -> bool| self.jobs.iter().any(f);
        let live = any(|j| moves(j) && text(j, "state") != "publishing");
        let paused = any(|j| text(j, "state") == "paused");
        let all = |id: &'static str, label: &'static str, what: &'static str, cx: &mut Context<Self>| {
            button(t, id, label, Kind::Plain, true, cx.listener(move |this, _, _, cx| this.on_job(what, None, cx))).into_any_element()
        };
        let mut actions = Vec::new();
        if live {
            actions.push(all("pause-all", "Pause all", "pause", cx));
        }
        if paused {
            actions.push(all("resume-all", "Resume all", "resume", cx));
        }
        if any(is_ended) {
            actions.push(all("clear-finished", "Clear finished", "forget-jobs", cx));
        }
        actions.push(button(t, "limits", if self.slim() { "Limits" } else { "Speed limits" }, Kind::Quiet, true, cx.listener(|this, _, _, cx| this.ask_limits(cx))).into_any_element());
        if self.jobs.is_empty() {
            let body = vec![empty(t, "No transfers", "Drop files into a folder to upload them. What moves shows here, with the reason when it stops.").into_any_element()];
            return self.page(t, "Transfers", actions, body, cx);
        }
        // What needs the owner first, then what moves, then what ended. A
        // heading is a row of its own; only the rows in view are built.
        let mut order: Vec<usize> = (0..self.jobs.len()).collect();
        order.sort_by_key(|i| group(&self.jobs[*i]));
        let mut rows: Vec<Result<usize, usize>> = Vec::with_capacity(order.len() + 3);
        let mut last = usize::MAX;
        for i in order {
            let g = group(&self.jobs[i]);
            if g != last {
                rows.push(Err(g));
                last = g;
            }
            rows.push(Ok(i));
        }
        // Rows of another height come and go only with the number.
        if self.transfer_rows.item_count() != rows.len() {
            let at = self.transfer_rows.logical_scroll_top();
            self.transfer_rows.reset(rows.len());
            self.transfer_rows.scroll_to(at);
        }
        let this = cx.entity();
        let list = gpui::list(self.transfer_rows.clone(), move |i, _, cx| {
            let row = rows.get(i).copied();
            this.update(cx, |this, cx| {
                let inner = match row {
                    Some(Err(g)) => div().when(i > 0, |d| d.pt(em(18.))).pb(em(6.)).child(heading(["Needs you", "In progress", "Finished"][g], 13.)).into_any_element(),
                    Some(Ok(n)) if n < this.jobs.len() => this.job_row(t, n, cx),
                    _ => div().into_any_element(),
                };
                div().px(em(16.)).child(div().max_w(em(860.)).child(inner)).into_any_element()
            })
        });
        div().flex_1().min_w(em(0.)).h_full().flex().flex_col()
            .child(self.page_bar(t, "Transfers", actions, cx))
            .child(div().flex_1().min_h(em(0.)).pt(em(20.)).child(list.size_full()))
            .when(live, |d| d.child(div().flex_none().px(em(16.)).py(em(8.)).text_color(t.text_2).text_size(em(12.)).child("Transfers go on when you close this window.")))
            .into_any_element()
    }

    fn job_row(&self, t: Theme, i: usize, cx: &mut Context<Self>) -> El {
        let j = &self.jobs[i];
        let (g, slim) = (group(j), self.page_width() < 640.);
        let id = j["job"].as_i64().unwrap_or(0);
        let upload = text(j, "direction") == "upload";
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
        if first != 0 && !is_ended(j) {
            note += if first > 0 { ". Goes first" } else { ". Goes last" };
        }
        let arrived = (s == "complete" && !upload).then(|| file_of(j));
        if let Some(folder) = arrived.as_ref().and_then(|a| a.parent()) {
            note = format!("In {}", folder.display());
        }
        let beside = j["conflict"].as_str();
        if let Some(other) = beside {
            note = format!("Another device changed this file meanwhile, so both are kept. This one is {other}");
        }
        let name = j["name"].as_str().unwrap_or("Locked transfer").to_string();
        let wanted = name.clone();
        let (clash, homeless) = (upload && s == "blocked" && reason.starts_with("name collision"), upload && s == "blocked" && is_homeless(reason));
        let op = |what: &'static str, cx: &mut Context<Self>| Self::job_op(what, id, cx);
        let n = id as usize;
        let open = !is_ended(j) && s != "publishing";
        // One line for what ended, but for a name that has to be read.
        let short = g == 2 && beside.is_none();
        line(t)
            .when(short, |d| d.min_h(em(36.)).py(em(3.)))
            .child(icon(if upload { "upload" } else { "download" }, if g == 2 { t.text_2 } else { t.text }))
            .child(if short {
                div().flex_1().min_w(em(0.)).flex().items_center().gap(em(10.))
                    .child(div().min_w(em(60.)).flex_shrink(1.).truncate().child(name.clone()))
                    .child(div().min_w(em(0.)).flex_shrink(4.).truncate().text_size(em(12.)).text_color(color).child(note))
            } else {
                div().flex_1().min_w(em(0.)).flex().flex_col().child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(name.clone())).child(map::spot(div().id(("note", n)), ("note", n), note.clone()).role(Role::Label).aria_label(note.clone()).text_size(em(12.)).text_color(color).child(note))
            })
            .when(g == 1 && !slim, |d| d.child(div().w(em(150.)).h(em(4.)).rounded(em(2.)).bg(t.press()).child(div().h_full().rounded(em(2.)).bg(t.accent).w(gpui::relative(part)))))
            .when(!slim || g == 1, |d| d.child(div().flex_none().when(!slim, |d| d.w(em(130.))).flex().justify_end().text_color(t.text_2).child(if part > 0. && part < 1. { format!("{} of {}", ui::size(done), ui::size(size)) } else { ui::size(size) })))
            .child(div().flex_none().when(!slim, |d| d.min_w(em(150.))).flex().items_center().justify_end().gap(em(4.))
                .when(open && s != "blocked" && self.jobs.len() > 1, |d| {
                    let set = |to: i64, cx: &mut Context<Self>| Self::prioritize(id, to, cx);
                    d.when(first < 1, |d| d.child(button(t, ("first", n), "↑", Kind::Quiet, true, set(first + 1, cx)).aria_label(format!("{name} goes earlier")).px(em(6.))))
                        .when(first > -1, |d| d.child(button(t, ("later", n), "↓", Kind::Quiet, true, set(first - 1, cx)).aria_label(format!("{name} goes later")).px(em(6.))))
                })
                .when(open && moves(j), |d| d.child(icon_button(t, ("pause", n), "pause", format!("Pause {name}"), op("pause", cx))))
                .when(s == "paused", |d| d.child(icon_button(t, ("resume", n), "play", format!("Resume {name}"), op("resume", cx))))
                .when(clash, |d| d
                    .child(button(t, ("job-version", n), "New version", Kind::Plain, true, Self::redirect(id, json!({"newVersion": true}), cx)))
                    .child(button(t, ("job-both", n), "Keep both", Kind::Plain, true, Self::redirect(id, json!({"keepBoth": true}), cx))))
                .when(homeless, |d| d.child(button(t, ("job-place", n), "Choose a folder", Kind::Plain, self.can_write(), cx.listener(move |this, _, _, cx| this.show_place(id, wanted.clone(), cx)))))
                .when(s == "blocked" && !clash && !homeless, |d| d.child(button(t, ("retry", n), "Try again", Kind::Plain, true, op("resume", cx))))
                .when(s == "failed", |d| d.child(button(t, ("restart", n), "Try again", Kind::Plain, true, op("restart", cx))))
                .when_some(arrived, |d, at| d.child(icon_button(t, ("show", n), "folder", format!("Show {name} in its folder"), cx.listener(move |this, _, _, cx| this.show_in_folder(at.clone(), cx)))))
                .when(open, |d| d.child(icon_button(t, ("cancel", n), "close", format!("Cancel {name}"), op("cancel", cx))))
                .when(is_ended(j), |d| d.child(icon_button(t, ("forget", n), "close", format!("Take {name} off the list"), op("forget-jobs", cx)))))
            .into_any_element()
    }
}

/// A limit as the fields show it.
pub(super) fn megabytes(n: u64) -> String {
    let t = format!("{:.3}", n as f64 / 1e6);
    t.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The folder of an upload is gone.
fn is_homeless(reason: &str) -> bool {
    reason.starts_with("missing destination") || reason.contains("no longer in the vault")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_holds_every_name() {
        assert_eq!(address(Path::new("/a b/ü%.txt")), "file:///a%20b/%C3%BC%25.txt");
    }
}
