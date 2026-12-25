//! The devices of the vault, those that ask to join, and who owns it.

use super::*;

impl Drive {
    /// While one device alone owns the vault, its loss ends every
    /// administration of it.
    pub(super) fn one_owner(&self) -> bool {
        self.shared.is_none() && self.vault["ownerDevices"] == 1
    }

    /// Hands every device the keys that it may have, for one that missed
    /// some of them.
    fn send_keys(&mut self, cx: &mut Context<Self>) {
        self.running.insert("send-keys".into());
        self.ask(json!({"op": "send-keys"}), cx, |this, r, cx| {
            this.running.remove("send-keys");
            match r {
                Ok(v) => match v["sent"].as_u64().unwrap_or(0) as usize {
                    0 => this.say("No other device needs keys.", cx),
                    n => this.say(format!("The keys went to {}.", ui::plural(n, "device")), cx),
                },
                Err(e) => this.fail(&e, cx),
            }
        });
        cx.notify();
    }

    /// Asks an owner device to make this computer an owner device too.
    fn ask_to_own(&mut self, cx: &mut Context<Self>) {
        self.running.insert("ask-owner".into());
        self.ask(json!({"op": "ask-owner"}), cx, |this, r, cx| {
            this.running.remove("ask-owner");
            match r {
                Ok(v) => {
                    let request = text(&v, "request").to_string();
                    this.dialogs.show(Modal::AskOwner { request: request.clone(), code: text(&v, "code").into(), expires: v["expiresAt"].as_i64().unwrap_or(0) });
                    this.wait_to_own(request, cx);
                }
                Err(e) => this.fail(&e, cx),
            }
        });
        cx.notify();
    }

    /// Looks for the answer while the dialog with the code is open.
    fn wait_to_own(&mut self, mine: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let asked = this.update(cx, |this, _| {
                    let open = matches!(this.dialogs.open().map(|o| &o.modal), Some(Modal::AskOwner { request, .. }) if *request == mine);
                    open.then(|| this.call(json!({"op": "owner-status", "request": mine}), |r| r))
                });
                let Ok(Some(answer)) = asked else { return };
                let Ok(r) = answer.await else { continue };
                let go_on = this.update(cx, |this, cx| {
                    let Some(o) = this.dialogs.open() else { return false };
                    let Modal::AskOwner { request, expires, .. } = &o.modal else { return false };
                    if *request != mine {
                        return false;
                    }
                    let (number, over) = (o.number, *expires > 0 && crate::ui::now() > *expires);
                    let state = r.as_ref().map(|v| text(v, "state").to_string());
                    let why = match state.as_deref() {
                        Ok("pending") if !over => return true,
                        Ok("owner") => {
                            this.dialogs.close(number);
                            this.say("This computer has full access now.", cx);
                            this.load(cx);
                            return false;
                        }
                        Ok("rejected") => "The other device rejected the request.".to_string(),
                        // A fault of the network ends nothing.
                        Err(e) if !over => {
                            this.dialogs.fail(number, format!("{}. It asks again by itself.", ui::sentence(e).trim_end_matches('.')));
                            cx.notify();
                            return true;
                        }
                        _ => "The request ended. Start again when a device with full access is at hand.".into(),
                    };
                    this.dialogs.fail(number, why);
                    cx.notify();
                    false
                });
                if !go_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    pub(super) fn devices_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let mut body: Vec<El> = Vec::new();
        if !self.pairings.is_empty() {
            body.push(heading("Waiting for your approval", 13.).into_any_element());
            for (i, a) in self.pairings.iter().enumerate() {
                let request = text(a, "request").to_string();
                let asks: Vec<String> = text(a, "capabilities").split(',').filter(|c| !c.is_empty()).map(str::to_string).collect();
                // A device that is in the vault already asks to own it.
                let known = self.devices.iter().find(|d| d["device"] == a["device"] && text(d, "state") == "current").map(name_of);
                let person = self.person_of(a);
                let owns = person.is_none() && asks.iter().any(|a| a == "manage");
                // Its code cannot be checked here, so there is no approval.
                let outdated = a["outdated"] == true;
                let (title, wish) = match &known {
                    _ if person.is_some() => {
                        let name = person.clone().unwrap_or_default().0;
                        (format!("{name} asks to join with a device ({})", text(a, "platform")), "You invited this person".to_string())
                    }
                    Some(label) => (format!("{label} asks for full access"), "It is in this vault already".to_string()),
                    None => (format!("A new device ({})", text(a, "platform")), if owns { "Asks for full access".to_string() } else { format!("Asks to {}", can(&asks)) }),
                };
                let wish = match a["newer"] == true {
                    true => NEWER.to_string(),
                    _ if outdated => OUTDATED.to_string(),
                    _ => format!("{wish}; the request ends {}", ui::when(a["expiresAt"].as_i64().unwrap_or(0))),
                };
                let r2 = request.clone();
                let waits = !self.runs(&request);
                body.push(line(t).flex_wrap()
                    .child(map::spot(two(t, title, wish.clone()).id(("asks", i)), ("asks", i), wish).min_w(em(200.)))
                    .when(!outdated, |d| d.child(button(t, ("approve", i), "Enter its code", Kind::Primary, waits, cx.listener(move |this, _, _, cx| {
                        for f in [&this.fields.code, &this.fields.label] {
                            f.update(cx, |f, cx| f.set("", None, cx));
                        }
                        this.dialogs.show(Modal::Approve { request: request.clone(), asks: asks.clone(), known: known.clone(), owner: owns.then_some(true), person: person.clone() });
                        cx.notify();
                    }))))
                    .child(button(t, ("reject", i), "Reject", Kind::Plain, waits, cx.listener(move |this, _, _, cx| {
                        this.change(r2.clone(), json!({"op": "reject", "request": r2}), "The request was rejected.", cx)
                    })))
                    .into_any_element());
            }
        }
        if self.unread.is_none() && self.one_owner() {
            let actions = if self.owner() { vec![] } else {
                let may = self.online && !self.runs("ask-owner");
                vec![ui::unless(button(t, "ask-owner", "Get full access", Kind::Primary, may, cx.listener(|this, _, _, cx| this.ask_to_own(cx))), self.online, AWAY).into_any_element()]
            };
            let others = self.devices.iter().any(|d| text(d, "state") == "current" && d["thisDevice"] != true && !worker::is_worker(d));
            let words = if self.owner() && others {
                "If it is lost, no device can be added or removed any more. Your other devices can use the files, but they have limited access. On one of them, open Devices and choose Get full access."
            } else if self.owner() {
                "If it is lost, no device can be added or removed any more. Join with another device of yours, and give it full access here."
            } else {
                "This computer can use the files, but it cannot add or remove devices. If the other device is lost, nothing can. Get full access here too if this computer is yours alone."
            };
            body.push(div().when(!self.pairings.is_empty(), |d| d.pt(em(18.))).child(notice(t, if self.owner() { "Only this computer has full access" } else { "Only one device has full access" }, words, actions)).into_any_element());
        }
        body.push(if body.is_empty() { div() } else { div().pt(em(18.)) }.child(heading("Devices of this vault", 13.)).into_any_element());
        if let Some(why) = &self.unread {
            body.push(div().text_color(t.text_2).child(why.clone()).into_any_element());
        }
        // Those that are gone stand apart, and last.
        let (here, gone): (Vec<_>, Vec<_>) = self.devices.iter().enumerate().partition(|(_, d)| text(d, "state") == "current");
        let first_gone = gone.first().map(|x| x.0);
        for (i, d) in here.into_iter().chain(gone) {
            if first_gone == Some(i) {
                body.push(section("Removed").into_any_element());
            }
            let me = d["thisDevice"] == true;
            let current = text(d, "state") == "current";
            let id = text(d, "device").to_string();
            let label = name_of(d);
            let seen = d["lastSeen"].as_i64().map_or("never".into(), ui::when);
            let shown = if me { format!("{label} (this computer)") } else { label.clone() };
            let owns = text(d, "capabilities").split(',').any(|c| c == "manage");
            let caps: Vec<String> = text(d, "capabilities").split(',').map(str::to_string).collect();
            let may = if owns { "Full access".to_string() } else { format!("Limited access: can {}", can(&caps)) };
            body.push(line(t)
                .child(two(t, shown, if current { format!("{may}. Last seen {seen}") } else if d["lastSeen"].is_null() { "Opens nothing new of this vault".into() } else { format!("Opens nothing new of this vault. Last seen {seen}") }))
                .when(current && me && owns && self.owner(), |x| x.child(ui::unless(button(t, "send-keys", if self.runs("send-keys") { "Sending…" } else { "Send the keys again" }, Kind::Plain, self.online && !self.runs("send-keys"), cx.listener(|this, _, _, cx| this.send_keys(cx))), self.online, AWAY)
                    .tooltip(ui::tip("For a device that says it cannot open some files."))))
                // With one alone, the notice above has this button.
                .when(current && me && !owns && self.shared.is_none() && !self.one_owner(), |x| x.child(ui::unless(button(t, "ask-owner", "Get full access", Kind::Plain, self.online && !self.runs("ask-owner"), cx.listener(|this, _, _, cx| this.ask_to_own(cx))), self.online, AWAY)))
                .when(current && !me && self.owner(), |x| x.child(ui::unless(button(t, ("revoke", i), "Remove", Kind::Danger, self.online, cx.listener(move |this, _, _, cx| {
                    this.dialogs.show(Modal::Revoke { device: id.clone(), label: label.clone() });
                    cx.notify();
                })), self.online, AWAY)))
                .into_any_element());
            if !me && self.owner() && worker::is_worker(d) {
                body.push(self.worker_lines(t, i, d, cx));
            }
        }
        body.push(div().text_color(t.text_2).child(if self.owner() { "To add a device, open the drive on it and choose to join an existing vault." } else { "A device with full access adds and removes devices." }).into_any_element());
        self.page(t, "Devices", vec![], body, cx)
    }
}

/// A request whose code was made in another way than here.
const OUTDATED: &str = "The app on that device needs an update before it can join. Then ask again from it.";

/// The same, when the app here is the one from before.
const NEWER: &str = "This app is older than the one on that device. Update this app, and then approve the request here.";

/// What the owner called a device, or the start of its identifier.
pub(super) fn name_of(d: &Value) -> String {
    d["label"].as_str().map_or_else(|| text(d, "device").get(..8).unwrap_or("").to_string(), str::to_string)
}

/// The capabilities in words. Full access has a name of its own, and
/// to read is a part of each.
pub(super) fn can(list: &[String]) -> String {
    let words: Vec<&str> = list.iter().filter_map(|c| match c.as_str() {
        "read" => Some("read files"), "contribute" => Some("add and change files"), "derive" => Some("make previews"), "verify" => Some("verify files"),
        "manage" => None,
        other => Some(other),
    }).collect();
    match &words[..] {
        [] => "nothing".into(),
        [one] => one.to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}
