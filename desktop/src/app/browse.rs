//! The menu of actions, and changes that show before they are saved.

use super::*;
use gpui::{MouseButton, Pixels, Point};

#[derive(Clone, PartialEq)]
pub(super) enum Act {
    /// Opens the folder with this identifier.
    Go(String),
    Open,
    Preview,
    Verify,
    CopyName,
    CopyPath,
    /// Shows the transfer of a file that is not in the vault yet.
    Transfer,
    NewFolder,
    Sort(By),
    Reveal,
    Download,
    Versions,
    Rename,
    Move,
    Trash,
    UploadFiles,
    UploadFolder,
    MakePreviews,
    /// The storage for the new files of a folder.
    Place,
    NewShare,
    JoinShare,
    /// Makes a shared folder of a folder.
    Share,
    /// Into another vault.
    ToVault,
}

pub(super) struct Menu {
    at: Point<Pixels>,
    items: Vec<(Act, SharedString)>,
    on: usize,
}

impl Drive {
    pub(super) fn switch_grid(&mut self, cx: &mut Context<Self>) {
        self.grid = !self.grid;
        self.refocus = true;
        cx.notify();
    }

    /// Shows a change now and saves it behind the list.
    pub(super) fn edit(&mut self, change: Change, request: Value, done: String, undo: Option<Value>, cx: &mut Context<Self>) {
        let number = self.list.edit(change);
        self.last_undo = None;
        self.ask(request, cx, move |this, r, cx| {
            this.list.edit_ended(number);
            match r {
                Ok(_) if done.is_empty() => {}
                Ok(_) => {
                    this.last_undo = undo.clone();
                    this.say_undo(done, undo, cx)
                }
                Err(e) => this.fail(&e, cx),
            }
            this.load(cx);
        });
        cx.notify();
    }

    pub(super) fn trash_picked(&mut self, cx: &mut Context<Self>) {
        let list = self.list.picked();
        let ids: Vec<String> = list.iter().map(|e| text(e, "id").to_string()).collect();
        let done = match &list[..] {
            [] => return,
            [e] => format!("{} is in the trash.", text(e, "name")),
            _ => format!("{} items are in the trash.", list.len()),
        };
        let undo = Self::view_change("untrashItem", json!({"ids": ids}));
        let request = Self::view_change("trashItem", json!({"ids": ids}));
        self.edit(Change::Hide { ids, to: None }, request, done, Some(undo), cx);
    }

    /// Moves to a folder. The message takes it back when all came from
    /// one folder, which `from` names.
    ///
    /// Names that the folder has already are asked about first.
    pub(super) fn move_to(&mut self, ids: Vec<String>, from: Option<String>, to: String, cx: &mut Context<Self>) {
        let named: Vec<(String, String)> = self.list.rows.iter().filter(|e| ids.iter().any(|i| i == text(e, "id"))).map(|e| (text(e, "id").into(), text(e, "name").into())).collect();
        let names: Vec<&String> = named.iter().map(|x| &x.1).collect();
        // A move takes no two names that look alike, so each stands for itself.
        let each: Vec<&String> = named.iter().map(|x| &x.0).collect();
        self.ask(Self::view_change("preflight", json!({"id": to, "names": names, "sources": each})), cx, move |this, r, cx| {
            let states = r.ok().and_then(|v| v["names"].as_array().cloned()).unwrap_or_default();
            let taken: Vec<(String, String)> = named.into_iter().zip(states).filter(|(_, s)| matches!(text(s, "state"), "identical" | "similar" | "duplicate")).map(|x| x.0).collect();
            if taken.is_empty() {
                this.move_now(ids, from, to, Vec::new(), cx);
            } else {
                this.dialogs.show(Modal::Taken { ids, from, to, taken });
            }
        });
    }

    /// Moves in one revision; those in `both` go in beside their namesakes.
    pub(super) fn move_now(&mut self, ids: Vec<String>, from: Option<String>, to: String, both: Vec<String>, cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        // A new name would not go away with the way back.
        let from = from.filter(|_| both.is_empty());
        let mut what = json!({"ids": ids, "folder": to});
        if !both.is_empty() {
            what["keepBoth"] = json!(both);
        }
        let request = Self::view_change("moveItem", what);
        let undo = from.map(|f| Self::view_change("moveItem", json!({"ids": ids, "folder": f})));
        let done = format!("Moved {}.", ui::plural(ids.len(), "item"));
        self.edit(Change::Hide { ids, to: Some(to) }, request, done, undo, cx);
    }

    // -- the menu of actions ----------------------------------------------------------

    pub(super) fn open_menu(&mut self, at: Point<Pixels>, items: Vec<(Act, SharedString)>, window: &mut Window, cx: &mut Context<Self>) {
        if items.is_empty() || self.covered() {
            return;
        }
        self.menu = Some(Menu { at, items, on: 0 });
        window.focus(&self.menu_focus.clone(), cx);
        cx.notify();
    }

    /// Everything that can be done with the selection.
    pub(super) fn open_actions(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self.list.picked();
        let mut items = Vec::new();
        if picked.is_empty() && !self.list.picked_jobs().is_empty() {
            items.push((Act::Transfer, SharedString::from("Show the transfer")));
        }
        if let [e] = &picked[..] {
            let folder = is_folder(e);
            if folder || self.online {
                items.push((Act::Open, SharedString::from(if folder { "Open" } else { "Open a read-only copy" })));
            }
            if !folder {
                items.push((Act::Preview, SharedString::from("Preview")));
            }
            if self.list.found.is_some() {
                items.push((Act::Reveal, SharedString::from("Show in folder")));
            }
        }
        if !picked.is_empty() && self.online {
            items.push((Act::Download, SharedString::from("Download")));
        }
        if matches!(&picked[..], [e] if !is_folder(e)) {
            items.push((Act::Versions, SharedString::from("Version history")));
            if self.online {
                items.push((Act::Verify, SharedString::from("Verify now")));
            }
        }
        if picked.len() == 1 {
            items.push((Act::CopyName, SharedString::from("Copy name")));
        }
        if !picked.is_empty() {
            items.push((Act::CopyPath, SharedString::from(if picked.len() == 1 { "Copy path" } else { "Copy paths" })));
        }
        if !picked.is_empty() && self.can_write() {
            if picked.len() == 1 {
                items.push((Act::Rename, SharedString::from("Rename")));
            }
            if matches!(&picked[..], [e] if is_folder(e)) {
                items.push((Act::MakePreviews, SharedString::from("Make missing previews")));
                // Without spread files every place holds everything.
                if self.owner() && self.coverage["placement"]["spread"] == true {
                    items.push((Act::Place, SharedString::from("Storage for new files")));
                }
            }
            if self.shared.is_none() && self.owner() && matches!(&picked[..], [e] if is_folder(e)) {
                items.push((Act::Share, "Share this folder".into()));
            }
            items.extend([(Act::Move, "Move to a folder".into()), (Act::Trash, "Move to trash".into())]);
        }
        if !picked.is_empty() && self.online && !self.vaults_to().is_empty() {
            let last = items.len() - usize::from(matches!(items.last(), Some((Act::Trash, _))));
            items.insert(last, (Act::ToVault, "Move or copy to another vault".into()));
        }
        self.open_menu(at, items, window, cx);
    }

    pub(super) fn open_upload(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = vec![(Act::UploadFiles, "Files".into()), (Act::UploadFolder, "A folder".into())];
        // The button beside it has no room in a narrow window.
        if self.page_width() < 760. {
            items.push((Act::NewFolder, "New empty folder".into()));
        }
        self.open_menu(at, items, window, cx);
    }

    /// The orders of the files. The present one has an arrow and turns
    /// round when it is chosen again.
    pub(super) fn open_sort(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.list.order();
        let items = [By::Name, By::Time, By::Size].map(|by| {
            let arrow = match now { Some((now, down)) if now == by => if down { " ↓" } else { " ↑" }, _ => "" };
            (Act::Sort(by), format!("{}{arrow}", files::by_words(by)).into())
        });
        self.open_menu(at, items.to_vec(), window, cx);
    }

    /// The key that does the same in the list.
    fn key_of(act: &Act) -> String {
        match act {
            Act::Open => keys::of(InList::Open),
            Act::Preview => keys::of(InList::Preview),
            Act::Rename => keys::of(InList::Rename),
            Act::Trash => keys::of(InList::Trash),
            Act::CopyPath => keys::of(InList::CopyPath),
            Act::UploadFiles => keys::shown("ctrl-u"),
            Act::NewFolder => keys::shown("ctrl-shift-n"),
            _ => String::new(),
        }
    }

    /// The folders between the vault and the open one.
    pub(super) fn open_path(&mut self, at: Point<Pixels>, folders: &[(String, String)], window: &mut Window, cx: &mut Context<Self>) {
        let items = folders.iter().map(|(name, id)| (Act::Go(id.clone()), name.clone().into())).collect();
        self.open_menu(at, items, window, cx);
    }

    pub(super) fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        window.focus(&self.list_focus.clone(), cx);
        cx.notify();
    }

    pub(super) fn act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
        let one = self.list.picked().first().cloned();
        match act {
            Act::Go(id) => self.open_folder(&id, window, cx),
            Act::UploadFiles => self.upload_dialog(false, cx),
            Act::UploadFolder => self.upload_dialog(true, cx),
            Act::Download => self.download(cx),
            Act::Move => self.show_move(cx),
            Act::Trash => self.trash_picked(cx),
            Act::NewFolder => self.ask_name(Modal::NewFolder, cx),
            Act::Sort(by) => self.sort_by(by, cx),
            Act::Transfer => self.go(View::Transfers, cx),
            Act::NewShare => self.ask_new_share(None, cx),
            Act::JoinShare => self.ask_join_share(cx),
            Act::ToVault => self.ask_share_move(cx),
            Act::Share => if let Some(e) = one { self.ask_new_share(Some((text(&e, "id").into(), text(&e, "name").into())), cx) },
            Act::CopyPath => self.copy_paths(cx),
            Act::Place => if let Some(e) = one { self.show_routing(&e, cx) },
            Act::MakePreviews => if let Some(e) = one { self.make_previews(self.list.path_of(&e), cx) },
            Act::Preview | Act::Verify | Act::CopyName | Act::Open | Act::Reveal | Act::Versions | Act::Rename => {
                let Some(e) = one else { return };
                match act {
                    Act::Open => self.open(&e, window, cx),
                    Act::Preview => self.preview(&e, cx),
                    Act::Verify => self.verify(&e, cx),
                    Act::CopyName => {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text(&e, "name").into()));
                        self.say("The name is copied.", cx);
                    }
                    Act::Reveal => self.open_folder(text(&e, "parent"), window, cx),
                    Act::Versions => self.show_versions(&e, cx),
                    _ => self.ask_name(Modal::Rename { id: text(&e, "id").into(), name: text(&e, "name").into() }, cx),
                }
            }
        }
    }

    pub(super) fn menu_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = &mut self.menu else { return };
        let n = m.items.len();
        match e.keystroke.key.as_str() {
            "down" => m.on = (m.on + 1) % n,
            "up" => m.on = (m.on + n - 1) % n,
            "home" => m.on = 0,
            "end" => m.on = n - 1,
            "enter" | "space" => {
                let act = m.items[m.on].0.clone();
                self.act(act, window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn menu_view(&self, t: Theme, window: &Window, cx: &mut Context<Self>) -> Option<El> {
        let m = self.menu.as_ref()?;
        let room = window.viewport_size();
        let real = |n: f32| em(n).to_pixels(window.rem_size());
        let (w, h, edge) = (real(230.), real(m.items.len() as f32 * 28. + 10.), real(6.));
        let x = m.at.x.min(room.width - w - edge).max(edge);
        let y = m.at.y.min(room.height - h - edge).max(edge);
        let close = |button| (button, cx.listener(|this: &mut Self, _: &gpui::MouseDownEvent, w: &mut Window, cx| this.close_menu(w, cx)));
        let ((left, on_left), (right, on_right)) = (close(MouseButton::Left), close(MouseButton::Right));
        Some(
            div().id("menu-room").occlude().absolute().inset_0().on_mouse_down(left, on_left).on_mouse_down(right, on_right)
                .child(
                    div().id("menu").role(Role::Menu).aria_label("Actions").track_focus(&self.menu_focus).on_key_down(cx.listener(Self::menu_key))
                        .occlude().absolute().left(x).top(y).w(w).p(em(4.)).flex().flex_col().rounded(em(8.)).border_1().border_color(t.border).bg(t.surface).shadow_lg()
                        .children(m.items.iter().enumerate().map(|(i, (act, label))| {
                            let act = act.clone();
                            map::spot(div().id(("menu", i)), ("menu", i), label.clone()).role(Role::MenuItem).aria_label(label.clone()).aria_selected(m.on == i)
                                .when(m.on == i, |d| d.aria_active_descendant())
                                .h(em(28.)).px(em(8.)).flex().items_center().rounded(em(4.)).cursor_pointer()
                                .when(m.on == i, |d| d.bg(t.selected()))
                                .hover(move |s| s.bg(t.hover()))
                                .when(act == Act::Trash, |d| d.text_color(t.failure))
                                .on_click(cx.listener(move |this, _, w, cx| this.act(act.clone(), w, cx)))
                                .child(div().flex_1().min_w(em(0.)).truncate().child(label.clone()))
                                .child(div().flex_none().text_size(em(12.)).text_color(t.text_2).child(Self::key_of(&m.items[i].0)))
                        })),
                )
                .into_any_element(),
        )
    }
}
