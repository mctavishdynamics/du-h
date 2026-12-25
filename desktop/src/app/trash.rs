//! What is in the trash.

use super::*;

impl Drive {
    /// Brings items back. `with` is what the person chose for them: another
    /// folder, or to keep both. Without a choice nothing goes elsewhere or
    /// gets another name.
    pub(super) fn restore(&mut self, ids: Vec<String>, name: String, with: Value, cx: &mut Context<Self>) {
        let job = if ids.len() == 1 { format!("restore-{}", ids[0]) } else { "restore-marked".into() };
        self.running.insert(job.clone());
        // Where each of them goes back to.
        let mut to: Vec<String> = self.trash.iter().filter(|x| ids.iter().any(|i| i == text(x, "id"))).map(|x| text(x, "from").trim_matches('/').to_string()).collect();
        if with["folder"].is_string() {
            to = vec![String::new()];
        }
        to.dedup();
        let place = match &to[..] { [one] if one.is_empty() => format!(" in {}", self.title()), [one] => format!(" in {one}"), _ => String::new() };
        let mut params = with.clone();
        if let [id] = &ids[..] { params["id"] = json!(id) } else { params["ids"] = json!(ids) }
        self.ask(Self::view_change("untrashItem", params), cx, move |this, r, cx| {
            this.running.remove(&job);
            match r {
                Ok(_) => {
                    this.load(cx);
                    this.say(match (ids.len(), with["keepBoth"] == true) {
                        (1, false) => format!("{name} is back{place}."),
                        (1, true) => format!("{name} is back{place}. If its name was taken, a number is behind it."),
                        _ => format!("{name} put back{place}. Where a name was taken, a number is behind it."),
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

    /// The selected ones that are still there.
    fn marked(&self) -> Vec<&Value> {
        let aim = self.aim();
        self.trash.iter().filter(|x| aim.iter().any(|a| a["id"] == x["id"])).collect()
    }

    /// Some items, or all, go in one revision; what came in since stays.
    pub(super) fn purge_many(&mut self, all: bool, cx: &mut Context<Self>) {
        let items: Vec<&Value> = if all { self.trash.iter().collect() } else { self.marked() };
        if let ([x], false) = (&items[..], all) {
            // Only as it shows here: one restored meanwhile stays.
            let (name, size) = (text(x, "name").to_string(), ui::size(x["size"].as_u64().unwrap_or(0)));
            self.dialogs.show(Modal::Purge {
                request: Self::view_change("purgeItem", json!({"id": x["id"], "trashed": x["trashed"]})),
                title: format!("Delete {name} forever?"),
                about: format!("This deletes it with everything in it and every version, {size} in all."),
                done: format!("{name} is deleted forever."),
            });
            return cx.notify();
        }
        if items.is_empty() {
            return;
        }
        let ids: Vec<&Value> = items.iter().map(|x| &x["id"]).collect();
        let trashed: Vec<&Value> = items.iter().map(|x| &x["trashed"]).collect();
        let size = if all { self.trash_size } else { items.iter().filter_map(|x| x["size"].as_u64()).sum() };
        let n = ui::plural(ids.len(), "item");
        let them = if ids.len() == 1 { "it" } else { "them" };
        self.dialogs.show(Modal::Purge {
            request: Self::view_change("purgeItem", json!({"ids": ids, "trashed": trashed})),
            title: if all { "Empty the trash?".into() } else { format!("Delete {n} forever?") },
            about: format!("This deletes {n} forever, with everything in {them} and every version, {} in all.", ui::size(size)),
            done: format!("{n} deleted forever."),
        });
        cx.notify();
    }

    pub(super) fn restore_marked(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.marked().iter().map(|x| text(x, "id").into()).collect();
        let name = match self.marked()[..] { [x] => text(x, "name").into(), _ => ui::plural(ids.len(), "item") };
        // Of several, one whose name is taken gets a number, as the words say.
        let with = if ids.len() == 1 { json!({}) } else { json!({"keepBoth": true}) };
        self.restore(ids, name, with, cx);
    }
}
