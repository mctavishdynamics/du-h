//! The storage that a folder names for its new files, where the service
//! spreads the files over several.

use super::*;

/// Where new files of the folder go now.
fn goes(now: &Value) -> String {
    let to: Vec<&str> = now["targets"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    match (&to[..], now["from"].as_str()) {
        ([], _) => "New files go where the service has room.".into(),
        (to, Some(from)) => format!("New files go to {}, as the folder {from} says.", to.join(", then ")),
        (to, None) => format!("New files go to {}.", to.join(", then ")),
    }
}

impl Drive {
    pub(super) fn show_routing(&mut self, e: &Value, cx: &mut Context<Self>) {
        let (id, name) = (text(e, "id").to_string(), text(e, "name").to_string());
        self.ask(Self::view_change("folderPlacement", json!({"id": id})), cx, move |this, r, cx| {
            match r {
                Ok(now) => {
                    let to = now["own"][0].as_str().map(String::from);
                    this.dialogs.show(Modal::Place { id, name, now, to });
                }
                Err(e) => this.fail(&e, cx),
            }
            cx.notify();
        });
    }

    pub(super) fn set_routing(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Place { id, to, .. }) = self.dialogs.open().map(|o| &o.modal) else { return };
        let targets: Vec<&String> = to.iter().collect();
        let request = Self::view_change("placeFolder", json!({"id": id, "targets": targets}));
        self.change_in(request, "New files go there from now on.", cx);
    }

    pub(super) fn routing_dialog(&self, t: Theme, name: &str, now: &Value, to: Option<&str>, busy: bool, cx: &mut Context<Self>) -> (String, Vec<El>, Vec<El>) {
        let mut places = vec![(None, "As the folder above".to_string())];
        // Only a place that takes new files; an older service names no state.
        for x in self.coverage["targets"].as_array().into_iter().flatten().filter(|x| matches!(text(x, "state"), "" | "active")) {
            places.push((Some(text(x, "targetId").to_string()), text(x, "targetId").to_string()));
        }
        let mut body = vec![div().child(goes(now)).into_any_element()];
        for (i, (id, label)) in places.into_iter().enumerate() {
            let on = id.as_deref() == to;
            body.push(ui::choice(t, ("place", i), label, on, cx.listener(move |this, _, _, cx| {
                if let Some(dialogs::Open { modal: Modal::Place { to, .. }, error, .. }) = this.dialogs.open_mut() {
                    *to = id.clone();
                    error.clear();
                }
                cx.notify();
            })).into_any_element());
        }
        body.push(div().text_color(t.text_2).child("Files that are there stay where they are. A storage that is full gives way to another.").into_any_element());
        (format!("Storage for new files in {name}"), body, vec![
            button(t, "modal-cancel", "Cancel", Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx))).into_any_element(),
            button(t, "modal-ok", if busy { "Saving…" } else { "Save" }, Kind::Primary, !busy, cx.listener(|this, _, w, cx| this.finish_dialog(w, cx))).into_any_element(),
        ])
    }
}
