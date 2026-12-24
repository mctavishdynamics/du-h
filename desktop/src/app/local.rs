//! The vault as files of this computer: the folder that shows it, and the
//! folders that are kept the same as one of the vault.

use super::*;

impl Drive {
    fn can_write_here(&self) -> bool {
        self.here_shared().is_none_or(|f| f["mayChange"] == true)
    }

    /// A shared folder that this person may only read is on screen.
    fn reads_only(&self) -> bool {
        !self.can_write_here()
    }

    /// Both upload by themselves, so the person first reads who can read it.
    fn tell_section(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let vault = self.shared.clone();
        notice(t, "Before files of this computer go into this folder", super::shares::TELL, vec![
            button(t, "told-files", "I know it", Kind::Plain, !self.runs("told-files"), cx.listener(move |this, _, _, cx| {
                this.change("told-files", json!({"op": "share-told", "vault": vault.clone()}), "You can mount and synchronize this folder now.", cx)
            })).into_any_element()])
    }

    /// The mount, and what it does not have to say.
    pub(super) fn mount_section(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let m = &self.status["mount"];
        let dir = text(m, "dir");
        if self.untold(self.shared.as_deref()) && self.can_write_here() {
            return vec![section("Files on this computer").into_any_element(), self.tell_section(t, cx)];
        }
        let reads = self.reads_only();
        let words = match (dir, text(m, "problem")) {
            ("", _) if reads => "Any program can then open the files of the shared folder. You may only read it, so nothing can be saved there. Choose an empty folder.".to_string(),
            (d, "") if reads && m["mounted"] == true => format!("{d}. You may only read this shared folder, so nothing can be saved there."),
            ("", _) => "Any program can then open and save the files of the vault. Choose an empty folder.".to_string(),
            (d, "") if m["mounted"] == true => format!("{d}. Files that programs save there are uploaded."),
            (d, "") => format!("{d}. It appears there in a moment."),
            (d, why) => format!("{d}. It is not there now: {}", ui::sentence(why)),
        };
        let busy = self.runs("mount");
        let mut actions = row();
        if dir.is_empty() {
            actions = actions.child(ui::unless(button(t, "mount", "Choose a folder", Kind::Plain, self.online && !busy, cx.listener(|this, _, _, cx| this.choose_mount(cx))), self.online && !busy, if busy { "It is being mounted." } else { AWAY }));
        } else {
            if m["mounted"] == true {
                let at = std::path::PathBuf::from(dir);
                actions = actions.child(button(t, "show-mount", "Open", Kind::Plain, true, cx.listener(move |_, _, _, cx| cx.open_with_system(&at))));
            }
            actions = actions.child(button(t, "unmount", "End it", Kind::Plain, !busy, cx.listener(|this, _, _, cx| {
                this.change("mount", json!({"op": "unmount"}), "The folder does not show the vault any more. What was saved there is still uploaded.", cx)
            })));
        }
        let mut out = vec![
            section("Files on this computer").into_any_element(),
            line(t).child(two(t, "The vault as a folder".into(), words)).child(actions).into_any_element(),
        ];
        if let Some(n) = m["staged"].as_u64().filter(|n| *n > 0) {
            let words = match n {
                1 => "1 file that was saved in the folder is not in the vault yet. It waits encrypted on this computer.".to_string(),
                n => format!("{n} files that were saved in the folder are not in the vault yet. They wait encrypted on this computer."),
            };
            out.push(div().text_color(t.text_2).child(words).into_any_element());
        }
        out
    }

    fn choose_mount(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Show the vault here".into()) });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(dir))) => this.mount_at(&dir[0], cx),
                Ok(Err(e)) => this.fail(&format!("the file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn mount_at(&mut self, dir: &std::path::Path, cx: &mut Context<Self>) {
        self.change("mount", json!({"op": "mount", "dir": dir}), "The vault is in this folder now, and will be there after each unlock.", cx)
    }

    /// Every synchronized folder, with what it needs from the person.
    pub(super) fn sync_section(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        if self.reads_only() {
            return vec![line(t).child(two(t, "Synchronized folders".into(), "You may only read this shared folder. A synchronization would also change it, so there is none here.".into())).into_any_element()];
        }
        if self.untold(self.shared.as_deref()) {
            return Vec::new();
        }
        let all = self.status["syncs"].as_array().cloned().unwrap_or_default();
        let mut out = vec![
            line(t).child(two(t, "Synchronized folders".into(), "A folder of this computer and one of the vault that are kept the same.".into()))
                .child(ui::unless(button(t, "add-sync", "Add a folder", Kind::Plain, self.online, cx.listener(|this, _, _, cx| {
                    for f in [&this.fields.source, &this.fields.sync_to] {
                        f.update(cx, |f, cx| f.clear(cx));
                    }
                    this.dialogs.show(Modal::AddSync);
                    cx.notify();
                })), self.online, AWAY)).into_any_element(),
        ];
        for (i, s) in all.iter().enumerate() {
            out.extend(self.sync_line(t, i, s, cx));
        }
        out
    }

    fn sync_line(&self, t: Theme, i: usize, s: &Value, cx: &mut Context<Self>) -> Vec<El> {
        let (id, dir) = (text(s, "sync").to_string(), text(s, "dir").to_string());
        let state = text(s, "state");
        let mut words = match state {
            "synced" => format!("The same on both sides, {} files.", s["files"].as_u64().unwrap_or(0)),
            "asks" => "It waits for your answer.".into(),
            "paused" => "Paused.".into(),
            "stopped" => format!("Stopped: {}", ui::sentence(text(s, "reason"))),
            "away" => format!("It waits: {}", ui::sentence(text(s, "reason"))),
            _ => "It is being compared.".into(),
        };
        match s["problems"].as_u64().unwrap_or(0) {
            0 => {}
            n => words += &format!(" Entries that need a look: {n}. They are listed by drive sync list."),
        }
        let title = match text(s, "folder") {
            "" => dir.clone(),
            f => format!("{dir} and {f}"),
        };
        let name = format!("sync-{id}");
        let free = !self.runs(&name);
        let act = |key: &'static str, label: &'static str, op: &'static str, question: Value, done: &'static str, cx: &mut Context<Self>| {
            let (id, name) = (id.clone(), name.clone());
            ui::frame(t, (key, i), label.into(), Kind::Plain, free, cx.listener(move |this, _, _, cx| {
                this.change(name.clone(), json!({"op": op, "sync": id, "question": question}), done, cx)
            })).child(label)
        };
        let mut actions = row();
        if state == "stopped" {
            actions = actions.child(act("sync-rejoin", "Rejoin", "sync-rejoin", Value::Null, "Both sides are merged again. Nothing is deleted by it.", cx));
        }
        actions = actions.child(match state {
            "paused" => act("sync-resume", "Go on", "sync-resume", Value::Null, "It goes on.", cx),
            _ => act("sync-pause", "Pause", "sync-pause", Value::Null, "It is paused.", cx),
        });
        actions = actions.child(act("sync-remove", "End it", "sync-remove", Value::Null, "The folder is not synchronized any more. The files of both sides stay.", cx));
        let mut out = vec![line(t).child(two(t, title, words)).child(actions).into_any_element()];
        let q = &s["question"];
        if q.is_object() {
            let mut said = String::new();
            for (key, where_) in [("in_vault", "deleted here and would go to the trash of the vault"), ("here", "deleted in the vault and would go to the trash here")] {
                match q[key].as_u64().unwrap_or(0) {
                    0 => {}
                    n => said += &format!("{n} files were {where_}. "),
                }
            }
            let names: Vec<&str> = q["names"].as_array().into_iter().flatten().filter_map(Value::as_str).take(5).collect();
            said += &format!("Among them: {}.", names.join(", "));
            out.push(notice(t, "Delete all these files?", &said, vec![
                act("sync-approve", "Move them to the trash", "sync-approve", q["id"].clone(), "They go to the trash.", cx).into_any_element(),
                act("sync-keep", "Bring them back", "sync-keep", q["id"].clone(), "They come back.", cx).into_any_element(),
            ]));
        }
        out
    }
}
