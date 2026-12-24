//! What is in the trash.

use super::*;

/// So many rows more show at a time.
pub(super) const SHOWN: usize = 100;

impl Drive {
    /// Brings items back. `with` is what the person chose for them: another
    /// folder, or to keep both. Without a choice nothing goes elsewhere or
    /// gets another name.
    pub(super) fn restore(&mut self, ids: Vec<String>, name: String, with: Value, cx: &mut Context<Self>) {
        let job = if ids.len() == 1 { format!("restore-{}", ids[0]) } else { "restore-marked".into() };
        self.running.insert(job.clone());
        let mut params = with.clone();
        if let [id] = &ids[..] { params["id"] = json!(id) } else { params["ids"] = json!(ids) }
        self.ask(Self::view_change("untrashItem", params), cx, move |this, r, cx| {
            this.running.remove(&job);
            match r {
                Ok(_) => {
                    this.load(cx);
                    this.say(match (ids.len(), with["keepBoth"] == true) {
                        (1, false) => format!("{name} is back."),
                        (1, true) => format!("{name} is back. If its name was taken, a number is behind it."),
                        _ => format!("{name} restored. Where a name was taken, a number is behind it."),
                    }, cx);
                }
                // Once a folder is chosen, it is not asked about again.
                Err(e) if e.starts_with("folder gone") && with["folder"].is_null() => this.dialogs.show(Modal::Back { ids, name, with, gone: true }),
                // The words of the check of names, which has no code.
                Err(e) if e.contains("already exists") || e.contains("name collision") => this.dialogs.show(Modal::Back { ids, name, with, gone: false }),
                Err(e) => this.fail(&e, cx),
            }
        });
        cx.notify();
    }

    /// Those that are ticked and still there, else none.
    fn marked(&self) -> Vec<&Value> {
        self.trash.iter().filter(|x| self.trash_marked.contains(text(x, "id"))).collect()
    }

    /// Some items, or all, go in one revision; what came in since stays.
    fn purge_many(&mut self, all: bool, cx: &mut Context<Self>) {
        let items: Vec<&Value> = if all { self.trash.iter().collect() } else { self.marked() };
        let ids: Vec<&Value> = items.iter().map(|x| &x["id"]).collect();
        let trashed: Vec<&Value> = items.iter().map(|x| &x["trashed"]).collect();
        let size = if all { self.trash_size } else { items.iter().filter_map(|x| x["size"].as_u64()).sum() };
        let n = ui::plural(ids.len(), "item");
        let them = if ids.len() == 1 { "it" } else { "them" };
        self.dialogs.show(Modal::Purge {
            request: Self::view_change("purgeItem", json!({"ids": ids, "trashed": trashed})),
            title: if all { "Empty the trash?".into() } else { format!("Delete {n} for good?") },
            about: format!("This deletes {n} for good, with everything in {them} and every version, {} in all.", ui::size(size)),
            done: format!("{n} deleted for good."),
        });
        cx.notify();
    }

    fn restore_marked(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.marked().iter().map(|x| text(x, "id").into()).collect();
        let name = match self.marked()[..] { [x] => text(x, "name").into(), _ => ui::plural(ids.len(), "item") };
        // One whose name is taken gets a number, as the words say then.
        self.restore(ids, name, json!({"keepBoth": true}), cx);
    }

    pub(super) fn trash_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let mut body: Vec<El> = Vec::new();
        if let Some(why) = &self.unread {
            body.push(div().text_color(t.text_2).child(why.clone()).into_any_element());
        } else if self.trash.is_empty() {
            body.push(empty(t, "The trash is empty", "What you move to the trash stays here for 30 days and can be restored.").into_any_element());
        }
        for (i, x) in self.trash.iter().take(self.trash_shown).enumerate() {
            let (id, name) = (text(x, "id").to_string(), text(x, "name").to_string());
            let left = x["daysLeft"].as_u64().unwrap_or(0);
            let note = format!("From {}, {}; {}", if text(x, "from") == "/" { "the top of the vault" } else { text(x, "from") }, ui::when(x["at"].as_i64().unwrap_or(0)),
                if left > 0 { format!("{} left", ui::plural(left as usize, "day")) } else { "past its 30 days".into() });
            let (trashed, size) = (x["trashed"].clone(), ui::size(x["size"].as_u64().unwrap_or(0)));
            let note = format!("{size}. {note}");
            let (id2, name2) = (id.clone(), name.clone());
            let on = self.trash_marked.contains(&id);
            let id3 = id.clone();
            body.push(line(t)
                .when(self.can_write(), |d| d.child(ui::tick(t, ("mark", i), format!("Select {name}"), on, cx.listener(move |this, _, _, cx| {
                    if !this.trash_marked.remove(&id3) {
                        this.trash_marked.insert(id3.clone());
                    }
                    cx.notify();
                })).flex_none()))
                .child(icon(if is_folder(x) { "folder" } else { "file" }, t.text))
                .child(two(t, name.clone(), note))
                .when(self.can_write(), |d| d.child(button(t, ("restore", i), "Restore", Kind::Plain, !self.runs(&format!("restore-{id}")), cx.listener(move |this, _, _, cx| {
                    this.restore(vec![id.clone()], name.clone(), json!({}), cx)
                }))))
                .when(self.owner(), |d| d.child(ui::unless(button(t, ("purge", i), "Delete for good", Kind::Danger, self.online, cx.listener(move |this, _, _, cx| {
                    // Only as it shows here: one restored meanwhile stays.
                    this.dialogs.show(Modal::Purge {
                        request: Self::view_change("purgeItem", json!({"id": id2, "trashed": trashed})),
                        title: format!("Delete {name2} for good?"),
                        about: format!("This deletes it with everything in it and every version, {size} in all."),
                        done: format!("{name2} is deleted for good."),
                    });
                    cx.notify();
                })), self.online, AWAY)))
                .into_any_element());
        }
        if self.trash.len() > self.trash_shown {
            let more = format!("Show more of {}", ui::plural(self.trash.len(), "item"));
            body.push(div().flex().pt(em(8.)).child(button(t, "trash-more", more, Kind::Plain, true, cx.listener(|this, _, _, cx| {
                this.trash_shown += SHOWN;
                cx.notify();
            }))).into_any_element());
        }
        let mut actions = Vec::new();
        let n = self.marked().len();
        if n > 0 {
            if self.can_write() {
                actions.push(button(t, "restore-marked", format!("Restore {n}"), Kind::Plain, !self.runs("restore-marked"), cx.listener(|this, _, _, cx| this.restore_marked(cx))).into_any_element());
            }
            if self.owner() {
                actions.push(ui::unless(button(t, "purge-marked", format!("Delete {n} for good"), Kind::Danger, self.online, cx.listener(|this, _, _, cx| this.purge_many(false, cx))), self.online, AWAY).into_any_element());
            }
        } else if self.owner() && !self.trash.is_empty() && self.unread.is_none() {
            actions.push(ui::unless(button(t, "empty-trash", "Empty trash", Kind::Danger, self.online, cx.listener(|this, _, _, cx| this.purge_many(true, cx))), self.online, AWAY).into_any_element());
        }
        self.page(t, "Trash", actions, body, cx)
    }
}
