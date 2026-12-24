//! The account at the service: its state, a storage of its own, everything
//! that the service holds about it, and the closure. A deployment of one
//! owner has only the data export.

use super::*;

/// What the daemon says of the account and of its export.
#[derive(Default)]
pub(super) struct Account {
    pub now: Value,
    pub export: Value,
}

#[derive(Debug, PartialEq)]
pub enum Own {
    /// `kind` is mirror or bucket.
    Storage { kind: &'static str },
    RemoveStorage,
    /// The account as the person saw it, and whether they said that they
    /// know what is lost.
    Close { account: Value, known: bool },
}

/// A bucket as people write it, with the folder in it.
fn place(s: &str) -> (String, String) {
    let s = s.trim().trim_start_matches("s3://");
    let (bucket, prefix) = s.split_once('/').unwrap_or((s, ""));
    (bucket.into(), prefix.trim_matches('/').into())
}

fn whole(s: &Value) -> String {
    match text(s, "prefix") {
        "" => text(s, "bucket").into(),
        prefix => format!("{}/{prefix}", text(s, "bucket")),
    }
}

/// How far the storage of the account is.
pub(super) fn reaches(s: &Value) -> String {
    let bucket = text(s, "kind") == "bucket";
    if let Some(why) = s["problem"].as_str() {
        let waits = if bucket && s["whole"] == true { " New changes wait for it." } else { "" };
        return format!("It fails since {}: {}.{waits}", ui::when(s["failingSince"].as_i64().unwrap_or(0)), why.trim_end_matches('.'));
    }
    let (lag, bytes) = (s["lag"].as_u64().unwrap_or(0), s["pendingBytes"].as_u64().unwrap_or(0));
    let left = if lag > 0 || bytes > 0 { format!("{} and {} are still to be copied.", ui::plural(lag as usize, "revision"), ui::size(bytes)) } else { "It holds every saved change.".into() };
    match (bucket, s["whole"] == true) {
        (false, _) => format!("A mirror. {left}"),
        (true, true) => format!("A change counts as saved when it is there. {left}"),
        (true, false) => format!("It is filled now, and counts when it holds everything. {left}"),
    }
}

/// The export that runs or ran last: a mark, a title and words.
fn exported(e: &Value) -> Option<(Mark, &'static str, String)> {
    let n = |k: &str| e[k].as_u64().unwrap_or(0);
    let so_far = format!("{} ({}) in {}", ui::plural(n("files") as usize, "file"), ui::size(n("bytes")), text(e, "to"));
    Some(match text(e, "state") {
        "running" => (Mark::Pending, "The files are being taken along", format!("{so_far}. You can go on working.")),
        "complete" => (Mark::Filled, "The export is complete", format!("{so_far}. With your recovery kit you restore from this folder without the service. It holds what was saved until now; choose the folder again later to bring it up to date.")),
        "incomplete" => {
            let names: Vec<&str> = e["lostFiles"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            (Mark::Failed, "The export lacks files that the service lost", format!("{so_far}. {} could not be read at the service: {}. Tell its administrator, and keep every device that still has your files.", ui::plural(n("lost") as usize, "file"), names.join(", ")))
        }
        "stopped" => (Mark::Failed, "The export is not complete", format!("{so_far}. {}. Choose the same folder again, and it goes on where it stopped.", ui::sentence(text(e, "problem")).trim_end_matches('.'))),
        _ => return None,
    })
}

impl Drive {
    /// Whether the account may store nothing here before it has a code.
    pub(super) fn uninvited(&self) -> bool {
        self.account.now["hosted"] == true && text(&self.account.now, "state") == "none"
    }

    pub(super) fn load_account(&mut self, cx: &mut Context<Self>) {
        self.look(Reading::Account, json!({"op": "account"}), cx, |this, r, _| {
            let new = r.unwrap_or(Value::Null);
            // Without the service it keeps what it said last.
            let changed = !new.is_null() && this.account.now != new;
            if changed {
                this.account.now = new;
            }
            changed
        });
        self.load_export(cx);
    }

    pub(super) fn load_export(&mut self, cx: &mut Context<Self>) {
        self.look(Reading::Export, json!({"op": "account-export-status"}), cx, |this, r, _| {
            let Some(v) = r.ok().filter(|v| this.account.export != *v) else { return false };
            this.account.export = v;
            true
        });
    }

    /// The first page of an account that has no storage here yet.
    pub(super) fn invitation(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        vec![
            div().child("Your account has no storage here yet. The administrator of the service gives you a code, which works once. To join a shared folder you need none.").into_any_element(),
            self.field(t, "Code of the invitation", &self.fields.invite),
            row().child(button(t, "accept-account", if self.setup_busy { "Asking…" } else { "Continue" }, Kind::Primary, !self.setup_busy, cx.listener(|this, _, _, cx| this.accept_account(cx)))).into_any_element(),
        ]
    }

    pub(super) fn accept_account(&mut self, cx: &mut Context<Self>) {
        let code = self.fields.invite.read(cx).text().trim().to_string();
        if code.is_empty() || self.setup_busy {
            return;
        }
        self.setup_busy = true;
        self.setup_error.clear();
        self.ask(json!({"op": "account-accept", "code": code}), cx, |this, r, cx| {
            this.setup_busy = false;
            match r {
                Ok(v) => {
                    this.account.now = v;
                    this.fields.invite.update(cx, |f, cx| f.clear(cx));
                }
                Err(e) => this.setup_error = ui::sentence(&e),
            }
        });
        cx.notify();
    }

    /// The account in the settings.
    pub(super) fn account_section(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let a = &self.account.now;
        if a.is_null() {
            return Vec::new();
        }
        let hosted = a["hosted"] == true;
        let mut body = Vec::new();
        if text(a, "state") == "suspended" {
            body.push(standing(t, 0, Mark::Pending, "The account is suspended".into(), "The administrator of the service did this. You read, download and take your files along as before. Nothing new is stored.".into(), vec![]));
        }
        if let Some(day) = a["closing"]["after"].as_i64() {
            body.push(standing(t, 0, Mark::Failed, format!("The account closes on {}", ui::time(day)), "Its vaults are deleted then. Until that day you read and take the files along, and store nothing new.".into(), vec![
                button(t, "reopen-account", "Take it back", Kind::Plain, self.online && !self.runs("reopen-account"), cx.listener(|this, _, _, cx| this.change("reopen-account", json!({"op": "account-reopen"}), "The account stays.", cx))).into_any_element()]));
        }
        if hosted {
            let all = a["quotaBytes"].as_u64().map(|q| format!(" of {}", ui::size(q))).unwrap_or_default();
            let vaults = a["vaults"].as_array().map_or(0, Vec::len);
            body.push(line(t).child(two(t, "Space of the account".into(), format!("{}{all} used by {}", ui::size(a["usedBytes"].as_u64().unwrap_or(0)), ui::plural(vaults, "vault")))).into_any_element());
            let own = &a["storage"];
            if a["storageOffered"] == true || !own.is_null() {
                let words = if own.is_null() { "None. Recovery depends on the service alone until you give it one, or take the files along.".into() } else { format!("{}. {}", whole(own), reaches(own)) };
                body.push(line(t).child(two(t, "A storage of your own".into(), words))
                    .child(button(t, "own-storage", if own.is_null() { "Add it" } else { "Change it" }, Kind::Plain, self.online, cx.listener(|this, _, _, cx| this.ask_own_storage(cx))))
                    .when(!own.is_null(), |d| d.child(button(t, "own-storage-remove", "Remove it", Kind::Plain, self.online, cx.listener(|this, _, _, cx| {
                        this.dialogs.show(Modal::Own(Own::RemoveStorage));
                        cx.notify();
                    })))).into_any_element());
            }
        }
        let running = text(&self.account.export, "state") == "running";
        if let Some((mark, title, words)) = exported(&self.account.export) {
            body.push(standing(t, 2, mark, title.into(), words, if running { vec![
                button(t, "export-stop", "Stop", Kind::Plain, !self.runs("export-stop"), cx.listener(|this, _, _, cx| this.change("export-stop", json!({"op": "account-export-stop"}), "The export stops. What it wrote stays.", cx))).into_any_element()] } else { vec![] }));
        }
        body.push(line(t).child(two(t, "Take the files along".into(), "Everything that the service holds about the account, into a folder: the encrypted vaults, from which the recovery kit restores without the service, and the records of the account.".into()))
            .child(button(t, "export", "Choose a folder", Kind::Plain, self.online && !running && !self.runs("export"), cx.listener(|this, _, _, cx| this.choose_export(cx)))).into_any_element());
        if hosted && a["closing"].is_null() && text(a, "state") != "none" {
            body.push(line(t).child(two(t, "Close the account".into(), "Deletes its vaults after a waiting time.".into()))
                .child(button(t, "close-account", "Close it", Kind::Danger, self.online, cx.listener(|this, _, _, cx| {
                    let account = this.account.now.clone();
                    this.dialogs.show(Modal::Own(Own::Close { account, known: false }));
                    cx.notify();
                }))).into_any_element());
        }
        body
    }

    fn choose_export(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Take the files into this folder".into()) });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(p))) => this.export_into(&p[0], cx),
                Ok(Err(e)) => this.fail(&format!("the file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn export_into(&mut self, to: &Path, cx: &mut Context<Self>) {
        self.running.insert("export".into());
        self.ask(json!({"op": "account-export", "to": to}), cx, |this, r, cx| {
            this.running.remove("export");
            match r {
                Ok(v) => this.account.export = v,
                Err(e) => this.fail(&e, cx),
            }
        });
        cx.notify();
    }

    pub(super) fn ask_own_storage(&mut self, cx: &mut Context<Self>) {
        let own = self.account.now["storage"].clone();
        let f = &self.fields;
        for (f, v) in [(&f.source, if own.is_null() { String::new() } else { whole(&own) }), (&f.endpoint, text(&own, "endpoint").into()), (&f.region, text(&own, "region").into()), (&f.access, String::new()), (&f.secret, String::new())] {
            f.update(cx, |f, cx| f.set(&v, None, cx));
        }
        self.dialogs.show(Modal::Own(Own::Storage { kind: if text(&own, "kind") == "bucket" { "bucket" } else { "mirror" } }));
        cx.notify();
    }

    /// The fields of the dialog. The service keeps its credentials only for
    /// the place that they belong to.
    pub(super) fn own_fields(&self, cx: &App) -> Vec<(&Entity<TextInput>, bool)> {
        let f = &self.fields;
        let fresh = !self.same_storage(cx);
        vec![(&f.source, true), (&f.endpoint, true), (&f.region, true), (&f.access, fresh), (&f.secret, fresh)]
    }

    fn same_storage(&self, cx: &App) -> bool {
        let (own, f) = (&self.account.now["storage"], &self.fields);
        let (bucket, prefix) = place(&f.source.read(cx).text());
        !own.is_null() && bucket == text(own, "bucket") && prefix == text(own, "prefix")
            && f.endpoint.read(cx).text().trim() == text(own, "endpoint") && f.region.read(cx).text().trim() == text(own, "region")
    }

    pub(super) fn finish_own(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::Own(Own::Storage { kind })) = self.dialogs.open().map(|o| &o.modal) else { return };
        let f = &self.fields;
        let get = |f: &Entity<TextInput>| f.read(cx).text().trim().to_string();
        let (bucket, prefix) = place(&get(&f.source));
        let (endpoint, region, access, secret) = (get(&f.endpoint), get(&f.region), get(&f.access), get(&f.secret));
        let keeps = self.same_storage(cx) && access.is_empty() && secret.is_empty();
        let missing = [("the bucket", bucket.is_empty()), ("the address of the storage", endpoint.is_empty()), ("its region", region.is_empty()), ("the access key and the secret key", !keeps && (access.is_empty() || secret.is_empty()))];
        if let Some((what, _)) = missing.iter().find(|m| m.1) {
            return self.dialog_error(&format!("Enter {what}."), cx);
        }
        let mut storage = json!({"kind": kind, "endpoint": endpoint, "region": region, "bucket": bucket, "prefix": prefix});
        if !keeps {
            storage["accessKey"] = json!(access);
            storage["secretKey"] = json!(secret);
        }
        self.change_in(json!({"op": "account-storage", "storage": storage}), "The service uses your storage. Make a new kit file, so that the kit names it, and look at where the vault is kept.", cx)
    }

    pub(super) fn own_dialog(&self, t: Theme, own: &Own, busy: bool, cx: &mut Context<Self>) -> (String, Vec<El>, Vec<El>, &'static str) {
        let p = |s: &str| div().child(s.to_string()).into_any_element();
        let dim = |s: &str| div().text_color(t.text_2).child(s.to_string()).into_any_element();
        match own {
            Own::Storage { kind } => {
                let mut body = vec![dim("An S3 bucket that belongs to you. It gets the encrypted files, and with your recovery kit you restore from it without this service. The service never deletes there: what you purge stays, encrypted, until you delete it.")];
                for (id, way, title, words) in [
                    ("own-mirror", "mirror", "As a mirror", "The service copies there after each change. A change never waits for it."),
                    ("own-bucket", "bucket", "As the place that counts", "A change counts as saved only when it is there. While your storage is away, changes wait."),
                ] {
                    body.push(ui::check(t, id, title, *kind == way, cx.listener(move |this, _, _, cx| {
                        if let Some(dialogs::Open { modal: Modal::Own(Own::Storage { kind }), .. }) = this.dialogs.open_mut() {
                            *kind = way;
                        }
                        cx.notify();
                    })).into_any_element());
                    if *kind == way {
                        body.push(dim(words));
                    }
                }
                body.extend([
                    self.field(t, "Bucket, or bucket/folder", &self.fields.source),
                    self.field(t, "Address of the storage", &self.fields.endpoint),
                    self.field(t, "Region", &self.fields.region),
                    self.field(t, "Access key", &self.fields.access),
                    self.field(t, "Secret key", &self.fields.secret),
                    dim(if self.account.now["storage"].is_null() { "Make credentials for the service that can read, write and list, and not delete. It keeps them sealed and never shows them again." } else { "Make credentials for the service that can read, write and list, and not delete. Without new ones it keeps those that it has." }),
                ]);
                ("A storage of your own".into(), body, vec![button(t, "modal-ok", if busy { "Trying it…" } else { "Use this storage" }, Kind::Primary, !busy, cx.listener(|this, _, _, cx| this.finish_own(cx))).into_any_element()], "Cancel")
            }
            Own::RemoveStorage => ("Remove your storage?".into(), vec![
                p("The service forgets its credentials and copies nothing more there. What is in it stays and gets older with each change. Then recovery depends on the service alone."),
            ], vec![button(t, "modal-ok", "Remove it", Kind::Danger, !busy, cx.listener(|this, _, _, cx| this.change_in(json!({"op": "account-storage-remove"}), "The service forgot your storage. Make a new kit file.", cx))).into_any_element()], "Keep it"),
            Own::Close { account, known } => {
                let vaults: Vec<Value> = account["vaults"].as_array().into_iter().flatten().map(|v| v["vaultId"].clone()).collect();
                let known = *known;
                let mut body: Vec<El> = account["losses"].as_array().into_iter().flatten().filter_map(Value::as_str).map(p).collect();
                body.push(p("It happens after a waiting time, and the settings show the day. Until then you read, download and take the files along, store nothing new, and can take the closure back."));
                body.push(ui::check(t, "know-losses", "I know what is lost", known, cx.listener(move |this, _, _, cx| {
                    if let Some(dialogs::Open { modal: Modal::Own(Own::Close { known: k, .. }), .. }) = this.dialogs.open_mut() {
                        *k = !known;
                    }
                    cx.notify();
                })).into_any_element());
                ("Close the account?".into(), body, vec![button(t, "modal-ok", if busy { "Asking…" } else { "Close the account" }, Kind::Danger, known && !busy, cx.listener(move |this, _, _, cx| {
                    this.change_in(json!({"op": "account-close", "vaults": vaults}), "The closure is asked for. The settings show the day.", cx)
                })).into_any_element()], "Keep the account")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bucket_is_named_with_its_folder() {
        assert_eq!(place(" s3://mine/drive/a/ "), ("mine".into(), "drive/a".into()));
        assert_eq!(place("mine"), ("mine".into(), String::new()));
    }

    #[test]
    fn an_export_that_lacks_files_is_not_called_complete() {
        let e = |state: &str| exported(&json!({"state": state, "to": "/x", "files": 3, "bytes": 10, "lost": 1, "lostFiles": ["objects/a"], "problem": "the service is away"}));
        assert!(e("none").is_none());
        assert!(e("complete").unwrap().1.contains("complete"));
        let (mark, _, words) = e("incomplete").unwrap();
        assert!(matches!(mark, Mark::Failed) && words.contains("objects/a"));
        assert!(e("stopped").unwrap().2.contains("The service is away."));
    }
}
