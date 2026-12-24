//! The recovery kit, the name, unlocking, the account and the version.

use super::*;

impl Drive {
    /// The pictures that this window holds. They are nowhere else on this
    /// computer.
    fn previews_line(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let (n, bytes) = self.pictures.held().fold((0, 0), |(n, b), p| (n + 1, b + p.bytes.len() as u64));
        let words = match n {
            0 => "None now.".to_string(),
            _ => format!("{}, only in the memory of this window. They load again when you look at them.", ui::size(bytes)),
        };
        line(t).child(two(t, "Cached previews".into(), words))
            .child(ui::unless(button(t, "clear-previews", "Clear cached previews", Kind::Plain, n > 0, cx.listener(|this, _, _, cx| {
                this.pictures.clear();
                this.say("The cached previews are cleared.", cx);
                cx.notify();
            })), n > 0, "There are none.")).into_any_element()
    }

    /// How much of the content the search knows, and the rebuild.
    fn index_line(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let i = &self.index["index"];
        let running = i["rebuilding"] == true;
        let words = if self.index.is_null() { "Reading.".to_string() } else {
            let mut w = format!("{}.", super::files::content_words(&self.index["coverage"]["content"]));
            if running {
                w += " The index is being built; the search goes on with the former one meanwhile.";
            }
            if let Some(n) = i["failed"].as_u64().filter(|n| *n > 0) {
                w += &format!(" {n} could not be indexed lately.");
            }
            w
        };
        line(t).child(two(t, "Search in the content of files".into(), words))
            .child(button(t, "index-rebuild", "Build the index again", Kind::Plain, self.online && !running && !self.runs("index-rebuild"), cx.listener(|this, _, _, cx| {
                this.change("index-rebuild", json!({"op": "index", "rebuild": true}), "The index is being built.", cx);
            }))).into_any_element()
    }

    /// Reads the state of the index while the settings show it.
    pub(super) fn load_index(&mut self, cx: &mut Context<Self>) {
        self.read(Reading::Index, json!({"op": "index"}), cx, |this, r, cx| {
            if let Some(v) = r.ok().filter(|v| this.index != *v) {
                this.index = v;
                cx.notify();
            }
        });
    }

    pub(super) fn name_vault(&mut self, cx: &mut Context<Self>) {
        let name = self.fields.vault.read(cx).text().trim().to_string();
        if !name.is_empty() && name != text(&self.vault, "name") {
            self.change("name-vault", Self::view_change("nameVault", json!({"name": name})), "The vault has its new name on every device.", cx)
        }
    }

    pub(super) fn settings_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let v = &self.vault;
        let i = &self.status["independent"];
        let independent = i["covered"].as_u64().map_or_else(|| ui::sentence(text(i, "reason")), |n| format!("This computer can restore everything up to revision {n} without the service."));
        let mut body: Vec<El> = Vec::new();
        let copied = |id: &'static str, label: &'static str, what: String, cx: &mut Context<Self>| button(t, id, label, Kind::Plain, !what.is_empty(), cx.listener(move |this, _, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(what.clone()));
            this.say("Copied.", cx);
        }));
        // The kit, the name and the people of a shared folder are under People.
        let shared = self.shared.is_some();
        if shared {
            body.push(div().text_color(t.text_2).child("This is about this computer. The shared folder itself is under People.").into_any_element());
        } else if self.owner() {
            body.extend(self.recovery_section(t, cx));
            body.push(div().text_color(t.text_2).child(independent).into_any_element());
            body.extend(self.drill_section(t, cx));
            body.extend(self.deployment_section(t, cx));
            if self.one_owner() {
                body.push(notice(t, "Only one device owns this vault", "It is this computer. If it is lost, nobody can add or remove devices any more. Make another device of yours an owner too.", vec![
                    button(t, "second-owner", "Open Devices", Kind::Plain, true, cx.listener(|this, _, _, cx| this.go(View::Devices, cx))).into_any_element()]));
            }
        } else {
            body.push(div().text_color(t.text_2).child("The owner device keeps the recovery kit and the name of this vault.").into_any_element());
            body.push(div().text_color(t.text_2).child(independent).into_any_element());
        }
        if self.owner() && !shared {
            body.push(section("Vault").into_any_element());
            body.push(row().items_end()
                .child(div().w(em(320.)).child(self.field(t, "Name of the vault", &self.fields.vault)))
                .child(button(t, "name-vault", "Save", Kind::Plain, self.online && !self.runs("name-vault"), cx.listener(|this, _, _, cx| this.name_vault(cx))))
                .into_any_element());
            body.push(self.limit_line(t, cx));
        }
        body.extend([
            section("Unlocking").into_any_element(),
            line(t).child(two(t, "Unlock passphrase".into(), "It opens the keys on this computer and nothing else.".into()))
                .child(button(t, "passphrase", "Change", Kind::Plain, true, cx.listener(|this, _, _, cx| {
                    this.dialogs.show(Modal::Passphrase);
                    cx.notify();
                }))).into_any_element(),
            if self.has_keyring() || self.status["keyring"]["on"] == true {
                let on = self.status["keyring"]["on"] == true;
                ui::check(t, "keyring", "Unlock when I sign in to this computer", on, cx.listener(move |this, _, _, cx| {
                    let done = if on { "From now on only the passphrase unlocks this computer." } else { "The keyring of your session unlocks this computer from now on." };
                    this.change("keyring", json!({"op": "keyring", "on": !on}), done, cx)
                })).into_any_element()
            } else {
                div().text_color(t.text_2).child("This session has no keyring, so the passphrase unlocks this computer.").into_any_element()
            },
            {
                let (s, on) = (&self.status["screenLock"], self.status["screenLock"]["on"] == true);
                div().flex().flex_col().gap(em(4.)).child(ui::check(t, "screen-lock", "Lock the vault when the screen of this computer locks", on, cx.listener(move |this, _, _, cx| {
                    let done = if on { "The screen does not lock the vault any more." } else { "From now on the vault locks with the screen." };
                    this.change("screen-lock", json!({"op": "screen-lock", "on": !on}), done, cx)
                }))).child(if on && s["state"] == "none" {
                    notice(t, "The vault does not lock with the screen now", "Nothing in this session tells when its screen locks. Lock the vault by hand.", vec![])
                } else {
                    div().text_color(t.text_2).child(if self.status["keyring"]["on"] == true {
                        "The transfers wait meanwhile. When you open the screen, the keyring unlocks the vault again, unless you locked it by hand."
                    } else {
                        "The transfers wait meanwhile. After that you type the passphrase."
                    }).into_any_element()
                }).into_any_element()
            },
            section("This window").into_any_element(),
            line(t).child(two(t, "Speed limits".into(), self.limit_words()))
                .child(button(t, "limits", "Change", Kind::Plain, true, cx.listener(|this, _, _, cx| this.ask_limits(cx)))).into_any_element(),
            self.previews_line(t, cx),
            line(t).child(two(t, "Keys".into(), "What the keyboard does in this window.".into()))
                .child(button(t, "keys", "Show", Kind::Plain, true, cx.listener(|this, _, _, cx| {
                    this.dialogs.show(Modal::Keys);
                    cx.notify();
                }))).into_any_element(),
        ]);
        body.extend(self.mount_section(t, cx));
        body.extend(self.sync_section(t, cx));
        if !shared {
            body.push(section("When something went wrong").into_any_element());
            body.push(line(t).child(two(t, "Restore from a kit".into(), "Another vault, from its kit and its storage: into a folder, or into this vault while it is empty.".into()))
                .child(button(t, "old", "Open", Kind::Plain, true, cx.listener(|this, _, w, cx| this.open_old(w, cx)))).into_any_element());
            if self.owner() {
                body.push(line(t).child(two(t, "Another device warns about the history".into(), "A device that saw more of the history than the service has now cannot go on by itself. Decide here which end the vault keeps.".into()))
                    .child(button(t, "lost-end", "Decide", Kind::Plain, self.online, cx.listener(|this, _, _, cx| {
                        this.fields.end.update(cx, |f, cx| f.clear(cx));
                        this.dialogs.show(Modal::LostEnd);
                        cx.notify();
                    }))).into_any_element());
            }
        }
        body.extend([
            section("Account").into_any_element(),
        ]);
        if !shared {
            body.extend(self.account_section(t, cx));
        }
        body.extend([
            div().text_color(t.text_2).child("Signing out ends the account session on this computer. Your keys stay protected here, and transfers wait until you sign in again.").into_any_element(),
            row().child(button(t, "sign-out", "Sign out", Kind::Plain, self.status["account"]["signedIn"] == true && !self.runs("sign-out"), cx.listener(|this, _, _, cx| this.change("sign-out", json!({"op": "sign-out"}), "You are signed out.", cx))))
                .child(button(t, "leave", "Use a different server", Kind::Plain, true, cx.listener(|this, _, _, cx| {
                    this.dialogs.show(Modal::Leave { to: None });
                    cx.notify();
                }))).into_any_element(),
        ]);
        body.push(section("Search").into_any_element());
        body.push(self.index_line(t, cx));
        let kept = self.kept(t, cx);
        if !shared && !kept.is_empty() {
            body.push(section("Set aside on this computer").into_any_element());
            body.extend(kept);
        }
        body.extend([
            section("About").into_any_element(),
            facts(t, [
                ("Vault", text(v, "vaultId").into()),
                ("This computer", text(v, "label").into()),
                ("Service", text(&self.status, "service").into()),
                ("Verified history", format!("Revision {}", self.head)),
                ("Built from", built(option_env!("DRIVE_COMMIT").unwrap_or(""), text(&self.service, "service"))),
                ("Protocol", "Version 1, not externally reviewed. Keep another copy of files you cannot replace.".into()),
            ].into_iter().filter(|f| !f.1.is_empty()).collect()).into_any_element(),
            row().child(copied("copy-vault", "Copy the vault identifier", text(v, "vaultId").to_string(), cx))
                .child(copied("copy-service", "Copy the address of the service", text(&self.status, "service").to_string(), cx)).into_any_element(),
        ]);
        self.page(t, "Settings", vec![], body, cx)
    }
}


/// The versions of this window and of the service: one when they are the
/// same.
fn built(window: &str, service: &str) -> String {
    let short = |s: &str| {
        let (commit, changes) = s.split_once('+').map_or((s, ""), |(c, _)| (c, " with changes"));
        if commit == "unknown" { String::new() } else { commit.chars().take(12).collect::<String>() + changes }
    };
    match (short(window), short(service)) {
        (w, s) if w == s => w,
        (w, s) if w.is_empty() => format!("service {s}"),
        (w, s) if s.is_empty() => format!("window {w}"),
        (w, s) => format!("window {w}, service {s}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_versions_are_named_when_they_differ() {
        assert_eq!(built("aaaaaaaaaaaabb", "aaaaaaaaaaaabb"), "aaaaaaaaaaaa");
        assert_eq!(built("aaaaaaaaaaaabb", "c0ffee"), "window aaaaaaaaaaaa, service c0ffee");
        assert_eq!(built("aaaaaaaaaaaabb+changes", "aaaaaaaaaaaabb"), "window aaaaaaaaaaaa with changes, service aaaaaaaaaaaa");
        assert_eq!(built("", "c0ffee"), "service c0ffee");
        assert_eq!(built("", "unknown"), "");
    }
}
