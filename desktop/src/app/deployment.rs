//! How the vault is deployed: the choice of a new vault, and the same later
//! in the settings, with what its recovery depends on.

use super::*;

/// What the daemon offers, and what the person chose of it.
#[derive(Default)]
pub(super) struct Deployment {
    pub now: Value,
    /// Why the choices could not be read.
    pub failed: String,
    /// Empty until the person takes another one than the suggestion.
    chosen: String,
    pub agreed: bool,
    /// The choice is open in the settings.
    open: bool,
}

impl Deployment {
    pub fn chosen(&self) -> &str {
        let first = [text(&self.now, "profile"), text(&self.now, "suggested")].into_iter().find(|id| self.fits(id)).unwrap_or("");
        if self.chosen.is_empty() { first } else { &self.chosen }
    }

    fn all(&self) -> &[Value] {
        self.now["choices"].as_array().map_or(&[], Vec::as_slice)
    }

    fn fits(&self, id: &str) -> bool {
        self.all().iter().any(|c| c["fits"] == true && text(c, "id") == id)
    }
}

impl Drive {
    /// Asks what a service offers, before there is a vault.
    pub(super) fn load_offer(&mut self, cx: &mut Context<Self>) {
        self.deployment = Default::default();
        let service = text(&self.status["account"], "service").to_string();
        self.ask_across(json!({"op": "profile", "service": service}), cx, |this, r, _| match r {
            Ok(v) => this.deployment.now = v,
            Err(e) => this.deployment.failed = ui::sentence(&e),
        });
    }

    pub(super) fn load_deployment(&mut self, cx: &mut Context<Self>) {
        self.read(Reading::Deployment, json!({"op": "profile"}), cx, |this, r, _| {
            if let Ok(v) = r {
                this.deployment.now = v;
            }
        });
    }

    /// The choices that fit the storage, what the chosen one promises, and
    /// the consent.
    pub(super) fn deployment_choice(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let d = &self.deployment;
        if !d.failed.is_empty() {
            return vec![div().text_color(t.failure).child(d.failed.clone()).into_any_element(),
                button(t, "offer-again", "Try again", Kind::Plain, true, cx.listener(|this, _, _, cx| { this.load_offer(cx); cx.notify(); })).into_any_element()];
        }
        if d.all().is_empty() {
            return vec![div().text_color(t.text_2).child("Asking the service where it keeps the files…").into_any_element()];
        }
        let chosen = d.chosen().to_string();
        let mut body = vec![heading("Where the files are kept", 15.).into_any_element()];
        for (n, c) in d.all().iter().enumerate().filter(|(_, c)| c["fits"] == true) {
            let id = text(c, "id").to_string();
            let on = id == chosen;
            const IDS: [&str; 5] = ["profile-0", "profile-1", "profile-2", "profile-3", "profile-4"];
            body.push(ui::check(t, IDS[n.min(4)], text(c, "title").to_string(), on, cx.listener(move |this, _, _, cx| {
                this.deployment.chosen = id.clone();
                this.deployment.agreed = false;
                cx.notify();
            })).into_any_element());
            if on {
                body.push(div().text_color(t.text_2).child(text(c, "guarantee").to_string()).into_any_element());
            }
        }
        if d.now["independent"] != true {
            body.push(div().child(text(&d.now, "depends").to_string()).into_any_element());
            body.push(ui::check(t, "agree", "I understand and agree", d.agreed, cx.listener(|this, _, _, cx| {
                this.deployment.agreed = !this.deployment.agreed;
                cx.notify();
            })).into_any_element());
        }
        body
    }

    /// The deployment in the settings of an owner device.
    pub(super) fn deployment_section(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let d = &self.deployment;
        if d.all().is_empty() {
            return Vec::new();
        }
        let mut body = vec![section("Where the vault is kept").into_any_element()];
        let choose = |cx: &mut Context<Self>| button(t, "deployment", "Choose", Kind::Plain, self.online, cx.listener(|this, _, _, cx| {
            this.deployment.open = true;
            this.deployment.agreed = false;
            cx.notify();
        })).into_any_element();
        if d.open {
            body.extend(self.deployment_choice(t, cx));
            let may = self.online && !self.runs("deployment") && (d.agreed || d.now["independent"] == true) && !d.chosen().is_empty();
            body.push(row()
                .child(button(t, "save-deployment", "Save", Kind::Primary, may, cx.listener(|this, _, _, cx| this.save_deployment(cx))))
                .child(button(t, "keep-deployment", "Cancel", Kind::Plain, true, cx.listener(|this, _, _, cx| {
                    this.deployment.open = false;
                    this.deployment.chosen.clear();
                    cx.notify();
                }))).into_any_element());
            return body;
        }
        let independent = d.now["independent"] == true;
        let words = if independent {
            format!("{} A way to the storage without the service passed its check on this computer.", text(&d.now, "guarantee"))
        } else {
            format!("{} {}", text(&d.now, "guarantee"), text(&d.now, "depends"))
        };
        let title = Some(text(&d.now, "title")).filter(|t| !t.is_empty());
        if d.now["differs"] == true {
            body.push(notice(t, "The storage is another one than you chose", "The service keeps the files in another kind of storage now. Look at what that means for the recovery.", vec![choose(cx)]));
        } else if d.now["waits"] == true {
            body.push(notice(t, "Choose how this vault is deployed", words.trim(), vec![choose(cx)]));
        } else {
            body.push(line(t).child(two(t, title.unwrap_or("Chosen with a newer version of the drive").into(), words.trim().into())).child(choose(cx)).into_any_element());
        }
        body
    }

    fn save_deployment(&mut self, cx: &mut Context<Self>) {
        let request = json!({"op": "set-profile", "profile": self.deployment.chosen(), "agree": self.deployment.agreed});
        self.running.insert("deployment".into());
        self.ask(request, cx, |this, r, cx| {
            this.running.remove("deployment");
            match r {
                Ok(v) => {
                    this.deployment = Deployment { now: v, ..Default::default() };
                    this.say("Every device of the vault knows it now.", cx);
                }
                Err(e) => this.fail(&e, cx),
            }
        });
        cx.notify();
    }
}
