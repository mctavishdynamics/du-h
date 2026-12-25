//! What the person changes in the list: the name in the row, the steps that
//! can be taken back, and the messages that name them.

use super::*;

/// A name that is being typed in the row of its item.
pub(super) struct Naming {
    /// None for a folder that is not made yet.
    pub id: Option<String>,
    pub was: String,
    folder: bool,
    /// The folder that holds it.
    pub parent: String,
    /// Why this name cannot be, as far as it is known.
    pub why: String,
    busy: bool,
    /// Which look at the names counts.
    look: usize,
}

/// A change that can be taken back.
pub(super) struct Step {
    number: usize,
    request: Value,
    /// The folder that has to hold these items by these names still.
    holds: Option<(String, Vec<(String, String)>)>,
}

/// A message at the foot of the window.
#[derive(Clone)]
pub(super) struct Toast {
    number: usize,
    pub words: String,
    /// The step that its button takes back.
    pub undo: Option<usize>,
    /// The file or folder on this computer that it is about.
    pub shows: Option<PathBuf>,
    /// A failure, which stays until it is closed.
    pub failed: bool,
}

/// So many messages show at once.
const TOASTS: usize = 3;

/// The name with the end that it had, when it was typed without one.
fn with_end(was: &str, typed: &str) -> String {
    let end = |s: &str| s.rfind('.').filter(|i| *i > 0).map(|i| s[i..].to_string());
    let is_end = |e: &str| (2..=6).contains(&e.len()) && e[1..].starts_with(|c: char| c.is_ascii_alphabetic()) && e[1..].chars().all(|c| c.is_ascii_alphanumeric());
    match end(was) {
        Some(e) if !end(typed).is_some_and(|t| is_end(&t) || t.eq_ignore_ascii_case(&e)) => format!("{typed}{e}"),
        _ => typed.to_string(),
    }
}

impl Drive {
    // -- a name in its row --------------------------------------------------------------

    /// Asks for the name of a new folder, in a row of the open one.
    pub(super) fn name_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.may_add_now(cx) {
            return;
        }
        self.begin_name(Naming { id: None, was: String::new(), folder: true, parent: self.list.folder.clone(), why: String::new(), busy: false, look: 0 }, window, cx);
    }

    /// Asks for another name of an item, in its row.
    pub(super) fn rename(&mut self, e: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent) = self.list.parent_of(std::slice::from_ref(e)) else { return };
        self.begin_name(Naming { id: Some(text(e, "id").into()), was: text(e, "name").into(), folder: is_folder(e), parent, why: String::new(), busy: false, look: 0 }, window, cx);
    }

    fn begin_name(&mut self, n: Naming, window: &mut Window, cx: &mut Context<Self>) {
        self.full = false;
        let stem = n.was.rfind('.').filter(|i| *i > 0 && !n.folder).unwrap_or(n.was.len());
        self.fields.rename.update(cx, |f, cx| f.set(&n.was, Some(0..stem), cx));
        self.naming = Some(n);
        let to = self.fields.rename.read(cx).focus_handle_of();
        window.focus(&to, cx);
        cx.notify();
    }

    /// Escape: everything stays as it was.
    pub(super) fn drop_name(&mut self, cx: &mut Context<Self>) {
        if self.naming.take().is_some() {
            self.refocus = true;
            self.fields.rename.update(cx, |f, cx| f.clear(cx));
            cx.notify();
        }
    }

    /// The item whose name is being typed, as `None` for a new folder.
    pub(super) fn names(&self, id: Option<&str>) -> bool {
        self.naming.as_ref().is_some_and(|n| n.id.as_deref() == id)
    }

    /// What is typed is checked with what this computer knows, a moment
    /// after the last key.
    pub(super) fn name_changes(&mut self, cx: &mut Context<Self>) {
        let typed = self.fields.rename.read(cx).text();
        let Some(n) = &mut self.naming else { return };
        n.look += 1;
        n.why.clear();
        let look = n.look;
        cx.notify();
        let name = if n.folder { typed.trim().to_string() } else { with_end(&n.was, typed.trim()) };
        if typed.trim().is_empty() || name == n.was {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(120)).await;
            this.update(cx, |this, cx| {
                let Some(n) = this.naming.as_ref().filter(|n| n.look == look && !n.busy) else { return };
                let (id, parent) = (n.id.clone(), n.parent.clone());
                this.look_at_name(&id, &parent, &name, cx, move |this, why, _| {
                    if let Some(n) = this.naming.as_mut().filter(|n| n.look == look) {
                        n.why = why.unwrap_or_default();
                    }
                });
            })
            .ok();
        })
        .detach();
    }

    /// Asks why an item cannot have this name in this folder, if so.
    fn look_at_name(&mut self, id: &Option<String>, parent: &str, name: &str, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Option<String>, &mut Context<Self>) + 'static) {
        let id = id.clone().unwrap_or_default();
        self.ask(Self::view_change("preflight", json!({"id": parent, "names": [name]})), cx, move |this, r, cx| {
            let why = match r {
                Err(e) => Some(ui::sentence(&e)),
                Ok(v) => {
                    let (n, there) = (&v["names"][0], &v["names"][0]["existing"]);
                    if n["state"] == "invalid" {
                        Some(format!("{}.", ui::sentence(text(n, "reason"))))
                    } else if !there.is_null() && text(there, "id") != id {
                        Some(format!("{} is in this folder already. Choose another name.", text(there, "name")))
                    } else {
                        None
                    }
                }
            };
            then(this, why, cx);
        });
    }

    /// Enter keeps the name, once this computer has checked it. A press
    /// elsewhere, `away`, keeps it too, or gives up one that cannot be.
    pub(super) fn keep_name(&mut self, away: bool, cx: &mut Context<Self>) {
        let typed = self.fields.rename.read(cx).text().trim().to_string();
        let Some(n) = self.naming.as_mut().filter(|n| !n.busy) else { return };
        let name = if n.folder { typed.clone() } else { with_end(&n.was, &typed) };
        if typed.is_empty() && !away {
            return;
        }
        if typed.is_empty() || name == n.was {
            return self.drop_name(cx);
        }
        n.busy = true;
        n.look += 1;
        let (id, parent, look, was) = (n.id.clone(), n.parent.clone(), n.look, n.was.clone());
        let (to, called) = (parent.clone(), name.clone());
        self.look_at_name(&id.clone(), &parent, &name, cx, move |this, why, cx| {
            // A name that was given up meanwhile changes nothing.
            let Some(n) = this.naming.as_mut().filter(|n| n.look == look) else { return };
            n.busy = false;
            if let Some(why) = why {
                if away {
                    this.drop_name(cx);
                    return this.say(format!("{why} The name was not changed."), cx);
                }
                n.why = why;
                return;
            }
            this.drop_name(cx);
            match id {
                None => {
                    let id = drive_daemon::Id::random().hex();
                    let request = Self::view_change("newFolder", json!({"id": to, "name": called, "newId": id}));
                    this.edit(Change::Add { folder: to, id: id.clone(), name: called }, request, String::new(), None, cx);
                    this.list.show(&id);
                }
                Some(id) => {
                    let request = Self::view_change("renameItem", json!({"id": id, "name": called}));
                    let back = Self::view_change("renameItem", json!({"id": id, "name": was}));
                    let holds = Some((to, vec![(id.clone(), called.clone())]));
                    this.rename_shelved(&id, &called);
                    this.edit(Change::Rename { id: id.clone(), name: called.clone() }, request, format!("{was} is {called} now."), Some((back, holds)), cx);
                    this.list.show(&id);
                }
            }
        });
        cx.notify();
    }

    /// The field in the row, with the reason below it when the name cannot
    /// be. A press beside it is a press elsewhere.
    pub(super) fn name_field(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let why = self.naming.as_ref().map(|n| n.why.clone()).unwrap_or_default();
        div().id("naming").relative().flex_1().min_w(em(0.)).ml(em(-4.)).font_weight(FontWeight::NORMAL)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.keep_name(true, cx)))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(self.fields.rename.clone())
            .when(!why.is_empty(), |d| d.child(gpui::deferred(gpui::anchored().snap_to_window_with_margin(px(8.)).child(
                div().pt(em(6.)).child(map::spot(div().id("bad-name"), "bad-name", why.clone()).role(Role::Alert).aria_label(why.clone())
                    .max_w(em(280.)).px(em(8.)).py(em(4.)).rounded(em(4.)).bg(t.text).text_color(t.ink).text_size(em(12.)).whitespace_normal().shadow(theme::floats()).child(why))))
                .with_priority(1)))
            .into_any_element()
    }

    // -- changes and the way back -----------------------------------------------------

    /// Shows a change now and saves it behind the list. `undo` takes it
    /// back, while the folder in it holds the items as this change left them.
    #[allow(clippy::type_complexity)]
    pub(super) fn edit(&mut self, change: Change, request: Value, done: String, undo: Option<(Value, Option<(String, Vec<(String, String)>)>)>, cx: &mut Context<Self>) {
        let number = self.list.edit(change);
        self.ask(request, cx, move |this, r, cx| {
            this.list.edit_ended(number);
            match r {
                Ok(_) => {
                    let step = undo.map(|(request, holds)| {
                        this.step_count += 1;
                        this.steps.push(Step { number: this.step_count, request, holds });
                        this.step_count
                    });
                    if !done.is_empty() {
                        this.say_undo(done, step, cx);
                    }
                }
                Err(e) => this.fail(&e, cx),
            }
            this.load(cx);
        });
        cx.notify();
    }

    /// Ctrl+Z: the last change that was not taken back yet.
    pub(super) fn undo_last(&mut self, cx: &mut Context<Self>) {
        if let Some(number) = self.steps.last().map(|s| s.number) {
            self.undo_step(number, cx);
        }
    }

    /// Takes one change back, unless the items changed since. Then it says
    /// so, and the step is left out.
    pub(super) fn undo_step(&mut self, number: usize, cx: &mut Context<Self>) {
        let Some(at) = self.steps.iter().position(|s| s.number == number) else { return };
        let step = self.steps.remove(at);
        self.toasts.retain(|x| x.undo != Some(number));
        self.running.insert("undo".into());
        cx.notify();
        let back = move |this: &mut Self, cx: &mut Context<Self>| {
            this.ask(step.request, cx, |this, r, cx| {
                this.running.remove("undo");
                match r {
                    Ok(_) => this.say("The last change is taken back.", cx),
                    Err(e) => this.fail(&format!("this change cannot be taken back any more: {e}"), cx),
                }
                this.load(cx);
            });
        };
        let Some((folder, items)) = step.holds else { return back(self, cx) };
        self.ask(Self::view_change("folder", json!({"id": folder})), cx, move |this, r, cx| {
            let same = r.as_ref().is_ok_and(|v| {
                let has = |(id, name): &(String, String)| v["entries"].as_array().is_some_and(|a| a.iter().any(|e| text(e, "id") == id && (name.is_empty() || text(e, "name") == name)));
                v["trashed"] != true && items.iter().all(has)
            });
            match r {
                _ if same => back(this, cx),
                Err(e) if !this.online => {
                    this.running.remove("undo");
                    this.fail(&format!("this change cannot be taken back now: {e}"), cx);
                }
                _ => {
                    this.running.remove("undo");
                    this.fail("this change cannot be taken back any more, because the item changed since", cx);
                }
            }
        });
    }

    // -- the messages ------------------------------------------------------------------

    pub(super) fn say(&mut self, what: impl Into<String>, cx: &mut Context<Self>) {
        self.say_undo(what.into(), None, cx)
    }

    /// A failure stays on screen until it is closed.
    pub(super) fn fail(&mut self, why: &str, cx: &mut Context<Self>) {
        self.say_undo(ui::sentence(why), None, cx);
        if let Some(last) = self.toasts.last_mut() {
            last.failed = true;
        }
    }

    /// Says what happened, for longer when it can be taken back, and as long
    /// as the pointer is on it. What offers Undo and what failed stay beside
    /// a later message, up to three; any other gives its place to it.
    pub(super) fn say_undo(&mut self, words: String, undo: Option<usize>, cx: &mut Context<Self>) {
        let time = Duration::from_secs(if undo.is_some() { 12 } else { 6 });
        self.toast_count += 1;
        let mine = self.toast_count;
        self.toasts.retain(|x| (x.undo.is_some() || x.failed) && x.words != words);
        while self.toasts.len() >= TOASTS {
            let at = self.toasts.iter().position(|x| !x.failed).unwrap_or(0);
            self.toasts.remove(at);
        }
        self.toasts.push(Toast { number: mine, words, undo, shows: None, failed: false });
        cx.spawn(async move |this, cx| {
            let mut time = time;
            loop {
                cx.background_executor().timer(time).await;
                let over = this.update(cx, |this, cx| {
                    let Some(at) = this.toasts.iter().position(|x| x.number == mine && !x.failed) else { return true };
                    if this.toast_held {
                        return false;
                    }
                    this.toasts.remove(at);
                    cx.notify();
                    true
                });
                if over.unwrap_or(true) {
                    return;
                }
                time = Duration::from_secs(2);
            }
        })
        .detach();
        cx.notify();
    }

    /// The words of the newest message.
    #[cfg(test)]
    pub(super) fn toast(&self) -> &str {
        self.toasts.last().map_or("", |x| &x.words)
    }

    /// The messages above the bar at the foot, the newest at the bottom.
    pub(super) fn toasts_view(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let last = self.toasts.last()?.number;
        let id = |name: &'static str, n: usize| -> gpui::ElementId { if n == last { name.into() } else { (name, n).into() } };
        Some(div().absolute().bottom(em(if self.foot() { FOOT + 11. } else { 12. })).left(em(12.)).right(em(12.)).flex().flex_col().items_center().gap(em(8.))
            .children(self.toasts.iter().map(|x| {
                let (n, words) = (x.number, x.words.clone());
                map::spot(div().id(id("toast", n)), id("toast", n), words.clone()).role(if x.failed { Role::Alert } else { Role::Status }).aria_label(words.clone())
                    .occlude().min_h(em(44.)).max_w(em(560.)).py(em(8.)).pl(em(12.)).pr(em(8.)).flex().items_center().gap(em(12.))
                    .rounded(em(4.)).border_1().border_color(t.edge).bg(t.float()).shadow(theme::floats())
                    .on_hover(cx.listener(|this, on: &bool, _, _| this.toast_held = *on))
                    .when(x.failed, |d| d.child(ui::lamp(t.failure)))
                    .child(div().min_w(em(0.)).pr(em(4.)).child(words.clone()))
                    .when_some(x.undo, |d, step| d.child(button(t, id("undo", n), "Undo", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.undo_step(step, cx)))))
                    .when_some(x.shows.clone(), |d, at| d.child(button(t, id("toast-show", n), "Show in folder", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.show_in_folder(at.clone(), cx)))))
                    .when(x.failed, |d| d
                        .child(button(t, id("toast-copy", n), "Copy", Kind::Plain, true, move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(words.clone()))))
                        .child(button(t, id("toast-close", n), "Close", Kind::Plain, true, cx.listener(move |this, _, _, cx| {
                            this.toasts.retain(|x| x.number != n);
                            this.toast_held = false;
                            cx.notify();
                        }))))
            })).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::with_end;

    #[test]
    fn a_name_without_its_end_keeps_it() {
        assert_eq!(with_end("plan.pdf", "new"), "new.pdf");
        assert_eq!(with_end("plan.pdf", "v1.2"), "v1.2.pdf");
        assert_eq!(with_end("plan.pdf", "new.txt"), "new.txt");
        assert_eq!(with_end("all.7z", "some.7z"), "some.7z");
        assert_eq!(with_end("README", "read me"), "read me");
        assert_eq!(with_end(".profile", "mine"), "mine");
    }
}
