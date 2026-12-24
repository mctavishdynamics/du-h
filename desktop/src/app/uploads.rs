//! From chosen or dropped files to the queue of the daemon.

use super::*;

impl Drive {
    pub(super) fn upload_dialog(&mut self, folders: bool, cx: &mut Context<Self>) {
        // The files go where the person was when they asked, also when they
        // go on to another folder before they chose.
        let Some(folder) = self.upload_folder(cx) else { return };
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(paths))) => this.upload(paths, folder, cx),
                Ok(Err(e)) => this.fail(&format!("the file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn cannot_add(&self) -> &'static str {
        if self.list.found.is_some() {
            "Clear the search to add files."
        } else if self.can_write() {
            "This folder is still being read. Try again in a moment."
        } else {
            "The service is unreachable, or this device may not add files."
        }
    }

    /// Whether a key may add something here now; otherwise it says why not.
    pub(super) fn may_add_now(&mut self, cx: &mut Context<Self>) -> bool {
        self.phase == Phase::Open && !self.undecided() && !self.covered() && self.view == View::Files && self.upload_folder(cx).is_some()
    }

    /// The folder on screen, or why nothing can be added to it.
    fn upload_folder(&mut self, cx: &mut Context<Self>) -> Option<String> {
        if self.can_add() {
            return Some(self.list.folder.clone());
        }
        let why = self.cannot_add();
        self.say(why, cx);
        None
    }

    pub(super) fn dropped(&mut self, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        if let Some(folder) = self.upload_folder(cx) {
            self.upload(files, folder, cx);
        }
    }

    /// Checks every name first, makes the folders, queues what is free and
    /// asks about the rest.
    pub(super) fn upload(&mut self, chosen: Vec<PathBuf>, folder: String, cx: &mut Context<Self>) {
        let paths = self.paths.clone();
        let ticket = self.requests.ticket(None);
        cx.spawn(async move |this, cx| {
            let (queued, clashes, problems) = cx
                .background_executor()
                .spawn(async move { queue(&paths, chosen, folder) })
                .await;
            this.update(cx, |this, cx| {
                if !this.requests.accept(ticket) {
                    return;
                }
                if queued > 0 {
                    this.say(format!("{} queued.", ui::plural(queued, "upload")), cx);
                }
                if let Some(modal) = Modal::after_upload(clashes, problems) {
                    this.dialogs.show(modal);
                }
                this.load(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn resolve_clash(&mut self, choice: &'static str, cx: &mut Context<Self>) {
        let now = self.dialogs.decide(choice == "newVersion");
        if choice != "skip" {
            for c in now {
                let mut r = json!({"op": "upload", "source": c.path, "destId": c.dest});
                if choice == "keepBoth" {
                    r["collision"] = json!("keepBoth");
                }
                self.ask(r, cx, |this, r, cx| {
                    if let Err(e) = r {
                        this.fail(&e, cx);
                    }
                });
            }
        }
        cx.notify();
    }
}

/// Queues chosen files and folders below a vault folder. Folders are made
/// first, so that empty ones are kept; links and special files are named.
fn queue(paths: &Paths, chosen: Vec<PathBuf>, id: String) -> (usize, Vec<Clash>, Vec<String>) {
    let view = |name: &str, params: Value| ipc::call(paths, json!({"op": "view", "view": name, "params": params}));
    let (mut queued, mut clashes, mut problems) = (0, Vec::new(), Vec::new());
    let mut work = vec![(chosen, id)];
    while let Some((items, id)) = work.pop() {
        let mut named: Vec<(PathBuf, String)> = Vec::new();
        for p in items {
            match p.file_name().and_then(|n| n.to_str()) {
                Some(n) => named.push((p.clone(), n.to_string())),
                None => problems.push(format!("{}: the name is not valid text", p.display())),
            }
        }
        let names: Vec<&str> = named.iter().map(|(_, n)| n.as_str()).collect();
        let checked = match view("preflight", json!({"id": id, "names": names})) {
            Ok(v) => v["names"].as_array().cloned().unwrap_or_default(),
            Err(e) => {
                problems.push(ui::sentence(&e));
                continue;
            }
        };
        for ((path, name), c) in named.into_iter().zip(checked) {
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) => {
                    problems.push(format!("{name}: {e}"));
                    continue;
                }
            };
            let state = text(&c, "state");
            let there = &c["existing"];
            match state {
                "invalid" => problems.push(format!("{name}: {}", text(&c, "reason"))),
                "duplicate" => problems.push(format!("{name}: another chosen item has this name")),
                _ if meta.is_dir() => {
                    let inner = if state == "ok" {
                        view("newFolder", json!({"id": id, "name": name})).map(|v| text(&v, "id").to_string())
                    } else if state == "identical" && there["kind"] == "folder" {
                        Ok(text(there, "id").to_string())
                    } else {
                        Err(format!("{} is in the way", text(there, "name")))
                    };
                    let list: Result<Vec<PathBuf>, String> = std::fs::read_dir(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|d| d.map(|e| e.map(|e| e.path()).map_err(|e| e.to_string())).collect());
                    match (inner, list) {
                        (Ok(inner), Ok(list)) => work.push((list, inner)),
                        (Err(e), _) | (_, Err(e)) => problems.push(format!("{name}: {e}")),
                    }
                }
                _ if !meta.is_file() => problems.push(format!("{name}: a link or a special file is not uploaded")),
                "ok" => match ipc::call(paths, json!({"op": "upload", "source": path, "destId": id})) {
                    Ok(_) => queued += 1,
                    Err(e) => problems.push(format!("{name}: {e}")),
                },
                _ => clashes.push(Clash {
                    path,
                    dest: id.clone(),
                    existing: text(there, "name").into(),
                    same: state == "identical",
                    folder: there["kind"] == "folder",
                }),
            }
        }
    }
    (queued, clashes, problems)
}
