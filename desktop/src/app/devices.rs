//! The devices of the vault and those that ask to join.

use super::*;

impl Drive {
    pub(super) fn devices_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let mut body: Vec<El> = Vec::new();
        if !self.pairings.is_empty() {
            body.push(heading("Waiting for your approval", 13.).into_any_element());
            for (i, a) in self.pairings.iter().enumerate() {
                let (request, asks) = (text(a, "request").to_string(), can(text(a, "capabilities")));
                let r2 = request.clone();
                body.push(line(t)
                    .child(two(t, format!("A new device ({})", text(a, "platform")), format!("Asks to {asks}; the request ends {}", ui::when(a["expiresAt"].as_i64().unwrap_or(0)))))
                    .child(button(t, ("approve", i), "Enter its code", Kind::Primary, true, cx.listener(move |this, _, _, cx| {
                            this.fields.code.update(cx, |f, cx| f.set("", None, cx));
                        this.fields.label.update(cx, |f, cx| f.set("", None, cx));
                        this.dialogs.show(Modal::Approve { request: request.clone(), asks: asks.clone() });
                        cx.notify();
                    })))
                    .child(button(t, ("reject", i), "Reject", Kind::Plain, true, cx.listener(move |this, _, _, cx| {
                        this.change(json!({"op": "reject", "request": r2}), "The request was rejected.", cx)
                    })))
                    .into_any_element());
            }
        }
        body.push(if self.pairings.is_empty() { div() } else { div().pt(px(18.)) }.child(heading("Devices of this vault", 13.)).into_any_element());
        if let Some(why) = &self.unread {
            body.push(div().text_color(t.text_2).child(why.clone()).into_any_element());
        }
        for (i, d) in self.devices.iter().enumerate() {
            let me = d["thisDevice"] == true;
            let current = text(d, "state") == "current";
            let id = text(d, "device").to_string();
            let label = d["label"].as_str().map_or(id.get(..8).unwrap_or("").to_string(), str::to_string);
            let seen = d["lastSeen"].as_i64().map_or("never".into(), ui::when);
            let shown = if me { format!("{label} (this computer)") } else { label.clone() };
            body.push(line(t)
                .child(two(t, shown, if current { format!("Can {}. Last seen {seen}", can(text(d, "capabilities"))) } else { "Removed".into() }))
                .when(current && !me && self.owner(), |x| x.child(ui::unless(button(t, ("revoke", i), "Remove", Kind::Danger, self.online, cx.listener(move |this, _, _, cx| {
                    this.dialogs.show(Modal::Revoke { device: id.clone(), label: label.clone() });
                    cx.notify();
                })), self.online, AWAY)))
                .into_any_element());
        }
        body.push(div().text_color(t.text_2).child(if self.owner() { "To add a device, open the drive on it and choose to join an existing vault." } else { "An owner device adds and removes devices." }).into_any_element());
        self.page(t, "Devices", vec![], body, cx)
    }
}

/// The capabilities in words.
fn can(list: &str) -> String {
    list.split(',').map(|c| match c {
        "contribute" => "add and change files", "manage" => "own the vault", "derive" => "make previews", "verify" => "verify files", other => other,
    }).collect::<Vec<_>>().join(", ")
}
