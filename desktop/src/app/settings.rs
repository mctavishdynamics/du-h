//! The recovery kit, the name, unlocking, the account and the version.

use super::*;

impl Drive {
    pub(super) fn test_kit(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Test this kit".into()),
        });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(p))) => this.change(json!({"op": "test-kit", "path": p[0]}), "The kit works: it restored a test file from storage.", cx),
                Ok(Err(e)) => this.fail(&format!("the file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// The same key in a new file beside the old one, with the present
    /// storage locations.
    pub(super) fn renew_kit(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Renew this kit".into()),
        });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(p))) => {
                    let name = p[0].file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    let out = p[0].with_file_name(format!("{name}-renewed.txt"));
                    let done = format!("The new kit is at {}. Test it, then replace your copies with it.", out.display());
                    this.change(json!({"op": "refresh-kit", "path": p[0], "out": out}), &done, cx)
                }
                Ok(Err(e)) => this.fail(&format!("the file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn name_vault(&mut self, cx: &mut Context<Self>) {
        let name = self.fields.vault.read(cx).text().trim().to_string();
        if !name.is_empty() && name != text(&self.vault, "name") {
            self.change(Self::view_change("nameVault", json!({"name": name})), "The vault has its new name on every device.", cx)
        }
    }

    pub(super) fn settings_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let v = &self.vault;
        let (mark, title, words) = match text(v, "recovery") {
            "recovery-ready" => (Mark::Filled, "The recovery kit works", "It was reopened and restored a test file from storage. Keep two copies of it in separate places."),
            "kit-exported" => (Mark::Pending, "The recovery kit is not tested", "A kit was saved, but nobody knows yet whether it can restore your files. Choose the saved file to find out."),
            _ => (Mark::Pending, "No recovery kit is saved", "If you lose this computer and have no other device, the files are lost."),
        };
        let i = &self.status["independent"];
        let independent = i["covered"].as_u64().map_or_else(|| ui::sentence(text(i, "reason")), |n| format!("This computer can restore everything up to revision {n} without the service."));
        let mut body: Vec<El> = Vec::new();
        if self.owner() {
            let test = button(t, "test-kit", if self.busy { "Restoring a test file…" } else { "Test a saved kit" }, if mark == Mark::Filled { Kind::Plain } else { Kind::Primary }, !self.busy && self.online, cx.listener(|this, _, _, cx| this.test_kit(cx)));
            body.push(standing(t, 2, mark, title.into(), words.into(), vec![test.into_any_element()]));
            body.push(line(t).child(two(t, "Renew a saved kit".into(), "Do it after the storage moved. The new file has the same key and the present storage locations; the old one keeps working.".into()))
                .child(button(t, "renew-kit", "Renew", Kind::Plain, !self.busy && self.online, cx.listener(|this, _, _, cx| this.renew_kit(cx)))).into_any_element());
        } else {
            body.push(div().text_color(t.text_2).child("The owner device keeps the recovery kit and the name of this vault.").into_any_element());
        }
        body.push(div().text_color(t.text_2).child(independent).into_any_element());
        if self.owner() {
            body.push(section("Vault").into_any_element());
            body.push(row().items_end()
                .child(div().w(px(320.)).child(self.field(t, "Name of the vault", &self.fields.vault)))
                .child(button(t, "name-vault", "Save", Kind::Plain, self.online && !self.busy, cx.listener(|this, _, _, cx| this.name_vault(cx))))
                .into_any_element());
        }
        body.extend([
            section("Unlocking").into_any_element(),
            if self.has_keyring() || self.status["keyring"]["on"] == true {
                let on = self.status["keyring"]["on"] == true;
                ui::check(t, "keyring", "Unlock when I sign in to this computer", on, cx.listener(move |this, _, _, cx| {
                    let done = if on { "From now on only the passphrase unlocks this computer." } else { "The keyring of your session unlocks this computer from now on." };
                    this.change(json!({"op": "keyring", "on": !on}), done, cx)
                })).into_any_element()
            } else {
                div().text_color(t.text_2).child("This session has no keyring, so the passphrase unlocks this computer.").into_any_element()
            },
            self.limits(t, cx),
            section("Account").into_any_element(),
            div().text_color(t.text_2).child("Signing out ends the account session on this computer. Your keys stay protected here, and transfers wait until you sign in again.").into_any_element(),
            row().child(button(t, "sign-out", "Sign out", Kind::Plain, self.status["account"]["signedIn"] == true, cx.listener(|this, _, _, cx| this.change(json!({"op": "sign-out"}), "You are signed out.", cx))))
                .child(button(t, "leave", "Use a different server", Kind::Plain, !self.busy, cx.listener(|this, _, _, cx| {
                    this.dialogs.show(Modal::Leave { to: None });
                    cx.notify();
                }))).into_any_element(),
        ]);
        let kept = self.kept(t, cx);
        if !kept.is_empty() {
            body.push(section("Set aside on this computer").into_any_element());
            body.extend(kept);
        }
        body.extend([
            section("About").into_any_element(),
            facts(t, vec![
                ("Vault", text(v, "vaultId").into()),
                ("This computer", text(v, "label").into()),
                ("Service", text(&self.status, "service").into()),
                ("Verified history", format!("Revision {}", self.head)),
                ("Protocol", "Version 1, not externally reviewed. Keep another copy of files you cannot replace.".into()),
            ]).into_any_element(),
        ]);
        self.page(t, "Settings", vec![], body, cx)
    }
}

