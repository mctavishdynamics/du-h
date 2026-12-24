//! The vault as files of this computer: the folder that shows it.

use super::*;

impl Drive {
    /// The mount, and what it does not have to say.
    pub(super) fn mount_section(&self, t: Theme, cx: &mut Context<Self>) -> Vec<El> {
        let m = &self.status["mount"];
        let dir = text(m, "dir");
        let words = match (dir, text(m, "problem")) {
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
}
