//! From chosen or dropped files to the queue of the daemon.

use super::*;

/// An upload whose files the daemon is reading.
pub(super) struct Gathering {
    watch: String,
    /// What it found so far; nothing until it takes longer than a moment.
    found: Option<(u64, u64)>,
    stopping: bool,
}

/// How often the window asks how far it is.
const LOOK: Duration = Duration::from_millis(250);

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

    /// Hands files and folders to the daemon, which walks them, makes the
    /// folders and queues what is free. A closed window stops nothing of it.
    /// What has a taken name comes back as a question.
    pub(super) fn upload(&mut self, chosen: Vec<PathBuf>, folder: String, cx: &mut Context<Self>) {
        if self.untold(self.shared.as_deref()) {
            self.dialogs.show(Modal::Told { vault: self.shared.clone().unwrap_or_default(), chosen, folder });
            return cx.notify();
        }
        let watch = drive_daemon::Id::random().hex();
        self.gathering.push(Gathering { watch: watch.clone(), found: None, stopping: false });
        self.follow(watch.clone(), cx);
        let request = json!({"op": "upload-tree", "sources": chosen, "destId": folder, "collision": "ask", "each": true, "watch": watch});
        self.ask(request, cx, move |this, r, cx| {
            let stopped = this.gathering.iter().any(|g| g.watch == watch && g.stopping);
            this.gathering.retain(|g| g.watch != watch);
            this.uploaded(r, &chosen, stopped, cx);
        });
        cx.notify();
    }

    /// What became of a request to upload.
    fn uploaded(&mut self, r: Reply, chosen: &[PathBuf], stopped: bool, cx: &mut Context<Self>) {
        let v = match r {
            Ok(v) => v,
            Err(_) if stopped => {
                self.load(cx);
                return self.say("Stopped. No file was uploaded.", cx);
            }
            Err(e) => return self.fail(&e, cx),
        };
        let list = |key: &str| v[key].as_array().cloned().unwrap_or_default();
        let (queued, same) = (list("jobs").len(), v["unchanged"].as_u64().unwrap_or(0) as usize);
        let mut words = Vec::new();
        if stopped {
            words.push(format!("It was too late to stop: {} in the queue.", ui::are(queued, "file")));
        } else if queued > 0 {
            words.push(format!("Uploading {}.", ui::plural(queued, "file")));
        }
        if same > 0 {
            words.push(format!("{} in the vault already.", ui::are(same, "file")));
        }
        if !words.is_empty() {
            self.say(words.join(" "), cx);
        }
        let problems = list("skipped").iter().map(|x| format!("{}: {}", below(text(x, "path"), chosen), text(x, "reason"))).collect();
        let clashes = list("asked").iter().map(|x| {
            let there = &x["existing"];
            Clash {
                path: text(x, "path").into(),
                dest: text(x, "folder").into(),
                existing: text(there, "name").into(),
                same: x["same"] == true,
                folder: there["folder"] == true,
                facts: [facts_of(there), facts_of(x)],
            }
        }).collect();
        if let Some(modal) = Modal::after_upload(clashes, problems) {
            self.dialogs.show(modal);
        }
        self.load(cx);
    }

    /// Asks how far the reading is until the answer to the upload is there.
    fn follow(&mut self, watch: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK).await;
                let asked = this.update(cx, |this, _| {
                    let g = this.gathering.iter().find(|g| g.watch == watch)?;
                    Some(this.call(json!({"op": "upload-progress", "watch": watch, "stop": g.stopping}), |r| r))
                });
                let Ok(Some(answer)) = asked else { return };
                let Ok(Ok(v)) = answer.await else { continue };
                this.update(cx, |this, cx| {
                    let Some(g) = this.gathering.iter_mut().find(|g| g.watch == watch) else { return };
                    let found = Some((v["files"].as_u64().unwrap_or(0), v["folders"].as_u64().unwrap_or(0)));
                    if v["over"] != true && g.found != found {
                        g.found = found;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// How far the reading of an upload is, once it takes a moment.
    pub(super) fn gather_words(&self) -> Option<String> {
        let (files, folders) = self.gathering.iter().find_map(|g| g.found)?;
        let mut words = if files + folders == 0 { "Reading what you chose".to_string() } else { format!("Preparing {}", ui::plural(files as usize, "file")) };
        if folders > 0 {
            words += &format!(" in {}", ui::plural(folders as usize, "folder"));
        }
        Some(words)
    }

    /// The bar over the page while the files of an upload are read.
    pub(super) fn gather_bar(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let words = self.gather_words()?;
        let g = self.gathering.iter().find(|g| g.found.is_some())?;
        let watch = g.watch.clone();
        Some(map::spot(div().id("gather"), "gather", words.clone()).role(Role::Status).aria_label(words.clone()).flex().items_center().gap(em(10.)).px(em(16.)).py(em(8.)).bg(t.surface).border_b_1().border_color(t.border)
            .child(icon("upload", t.text_2)).child(div().flex_1().min_w(em(0.)).child(words))
            .child(button(t, "stop-gather", if g.stopping { "Stopping…" } else { "Stop" }, Kind::Plain, !g.stopping, cx.listener(move |this, _, _, cx| {
                if let Some(g) = this.gathering.iter_mut().find(|g| g.watch == watch) {
                    g.stopping = true;
                }
                // At once, and not with the next look.
                this.ask(json!({"op": "upload-progress", "watch": watch, "stop": true}), cx, |_, _, _| {});
                cx.notify();
            }))).into_any_element())
    }

    pub(super) fn resolve_clash(&mut self, choice: &'static str, cx: &mut Context<Self>) {
        let now = self.dialogs.decide(choice == "version");
        if choice != "skip" {
            let mut by_folder: Vec<(String, Vec<PathBuf>)> = Vec::new();
            for c in now {
                match by_folder.iter_mut().find(|x| x.0 == c.dest) {
                    Some(x) => x.1.push(c.path),
                    None => by_folder.push((c.dest, vec![c.path])),
                }
            }
            for (folder, chosen) in by_folder {
                let request = json!({"op": "upload-tree", "sources": chosen, "destId": folder, "collision": choice});
                self.ask(request, cx, move |this, r, cx| this.uploaded(r, &chosen, false, cx));
            }
        }
        cx.notify();
    }
}

/// Size and time, as far as they are known.
fn facts_of(x: &Value) -> String {
    let size = x["size"].as_u64().map(ui::size);
    let time = x["mtimeMs"].as_i64().map(|ms| ui::time(ms / 1000));
    [size, time].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
}

/// The path from the item that was chosen on.
fn below(path: &str, chosen: &[PathBuf]) -> String {
    let at = Path::new(path);
    let inner = chosen.iter().filter_map(|c| at.strip_prefix(c.parent()?).ok()).find(|p| !p.as_os_str().is_empty());
    inner.unwrap_or(at).display().to_string()
}
