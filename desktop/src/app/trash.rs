//! What is in the trash.

use super::*;

impl Drive {
    pub(super) fn trash_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let mut body: Vec<El> = Vec::new();
        if let Some(why) = &self.unread {
            body.push(div().text_color(t.text_2).child(why.clone()).into_any_element());
        } else if self.trash.is_empty() {
            body.push(empty(t, "The trash is empty", "What you move to the trash stays here for 30 days and can be restored.").into_any_element());
        }
        for (i, x) in self.trash.iter().enumerate() {
            let (id, name) = (text(x, "id").to_string(), text(x, "name").to_string());
            let left = x["daysLeft"].as_u64().unwrap_or(0);
            let note = format!("From {}, {}; {}", if text(x, "from") == "/" { "the top of the vault" } else { text(x, "from") }, ui::when(x["at"].as_i64().unwrap_or(0)),
                if left > 0 { format!("{} left", ui::plural(left as usize, "day")) } else { "past its 30 days".into() });
            let (id2, name2) = (id.clone(), name.clone());
            body.push(line(t)
                .child(icon(if is_folder(x) { "folder" } else { "file" }, t.text))
                .child(two(t, name.clone(), note))
                .when(self.can_write(), |d| d.child(button(t, ("restore", i), "Restore", Kind::Plain, !self.runs(&format!("restore-{id}")), cx.listener(move |this, _, _, cx| {
                    this.change(format!("restore-{id}"), Self::view_change("untrashItem", json!({"id": id})), format!("{name} is back."), cx)
                }))))
                .when(self.owner(), |d| d.child(ui::unless(button(t, ("purge", i), "Delete for good", Kind::Danger, self.online, cx.listener(move |this, _, _, cx| {
                    this.dialogs.show(Modal::Purge { id: id2.clone(), name: name2.clone() });
                    cx.notify();
                })), self.online, AWAY)))
                .into_any_element());
        }
        self.page(t, "Trash", vec![], body, cx)
    }
}

