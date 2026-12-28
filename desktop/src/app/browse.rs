//! The menu of actions, and changes that show before they are saved.

use super::*;
use gpui::{MouseButton, Pixels, Point};

#[derive(Clone, PartialEq)]
pub(super) enum Act {
    /// Opens the folder with this identifier.
    Go(String),
    Open,
    Preview,
    /// Another surface.
    Page(View),
    Lock,
    PutBack,
    Purge,
    EmptyTrash,
    VerifyAll,
    Verify,
    CopyName,
    CopyPath,
    /// Shows the transfer of a file that is not in the vault yet.
    Transfer,
    Reveal,
    Download,
    /// Another program of this computer plays the video.
    PlayOutside,
    Versions,
    Rename,
    Move,
    Trash,
    UploadFiles,
    UploadFolder,
    /// The server downloads a file of the web.
    FromLink,
    /// The server unzips a ZIP file of the vault.
    Unzip,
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
    /// What it was opened for, whatever the list does meanwhile.
    aim: Vec<Value>,
}

impl Drive {
    /// Moves these to the trash. The keyboard goes to the item after them.
    fn trash_items(&mut self, list: Vec<Value>, cx: &mut Context<Self>) {
        let ids: Vec<String> = list.iter().map(|e| text(e, "id").to_string()).collect();
        let done = match &list[..] {
            [] => return,
            [e] => format!("{} is in the trash.", text(e, "name")),
            _ => format!("{} items are in the trash.", list.len()),
        };
        let undo = Self::view_change("untrashItem", json!({"ids": ids}));
        let request = Self::view_change("trashItem", json!({"ids": ids}));
        self.edit(Change::Hide { ids, to: None }, request, done, Some((undo, None)), cx);
    }

    /// The selection goes to the trash.
    pub(super) fn trash_picked(&mut self, cx: &mut Context<Self>) {
        self.trash_items(self.list.picked(), cx);
    }

    /// Before the open folder itself goes away, the one above it shows.
    fn leave_for(&mut self, items: &[String], window: Option<&mut Window>, cx: &mut Context<Self>) {
        let path = self.list.listing["path"].as_array().cloned().unwrap_or_default();
        let Some(at) = path.iter().position(|c| items.iter().any(|i| i == text(c, "id"))) else { return };
        if self.view != View::Files || self.list.found.is_some() {
            return;
        }
        let up = at.checked_sub(1).map_or(text(&self.vault, "root").to_string(), |i| text(&path[i], "id").to_string());
        self.show_folder(&up, window, cx);
    }

    /// Moves to a folder. The message takes it back when all came from
    /// one folder, which `from` names.
    ///
    /// Names that the folder has already are asked about first.
    pub(super) fn move_to(&mut self, items: Vec<(String, String)>, from: Option<String>, to: String, cx: &mut Context<Self>) {
        let names: Vec<&String> = items.iter().map(|x| &x.1).collect();
        // A move takes no two names that look alike, so each stands for itself.
        let each: Vec<&String> = items.iter().map(|x| &x.0).collect();
        self.ask(Self::view_change("preflight", json!({"id": to, "names": names, "sources": each})), cx, move |this, r, cx| {
            let states = r.ok().and_then(|v| v["names"].as_array().cloned()).unwrap_or_default();
            let taken: Vec<(String, String)> = items.iter().cloned().zip(states).filter(|(_, s)| matches!(text(s, "state"), "identical" | "similar" | "duplicate")).map(|x| x.0).collect();
            if taken.is_empty() {
                this.move_now(items, from, to, Vec::new(), cx);
            } else {
                this.dialogs.show(Modal::Taken { items, from, to, taken });
            }
        });
    }

    /// Moves in one revision; those in `both` go in beside their namesakes.
    pub(super) fn move_now(&mut self, items: Vec<(String, String)>, from: Option<String>, to: String, both: Vec<String>, cx: &mut Context<Self>) {
        if items.is_empty() {
            return;
        }
        let ids: Vec<String> = items.iter().map(|x| x.0.clone()).collect();
        // A new name would not go away with the way back.
        let from = from.filter(|_| both.is_empty());
        let mut what = json!({"ids": ids, "folder": to});
        if !both.is_empty() {
            what["keepBoth"] = json!(both);
        }
        let request = Self::view_change("moveItem", what);
        let place = if to == text(&self.vault, "root") { self.title() } else { self.folders.path(&to).last().map(|x| x.0.clone()).unwrap_or_default() };
        let done = match &items[..] { [one] => format!("Moved {} to {place}.", one.1), _ => format!("Moved {} to {place}.", ui::plural(items.len(), "item")) };
        let undo = from.map(|f| (Self::view_change("moveItem", json!({"ids": ids, "folder": f})), Some((to.clone(), items.clone()))));
        self.leave_for(&ids, None, cx);
        self.edit(Change::Hide { ids, to: Some(to) }, request, done, undo, cx);
    }

    // -- the menu of actions ----------------------------------------------------------

    pub(super) fn open_menu(&mut self, at: Point<Pixels>, items: Vec<(Act, SharedString)>, window: &mut Window, cx: &mut Context<Self>) {
        if items.is_empty() || self.covered() {
            return;
        }
        let aim = self.aim();
        self.menu = Some(Menu { at, items, on: 0, aim });
        window.focus(&self.menu_focus.clone(), cx);
        cx.notify();
    }

    /// Everything that can be done with the selection.
    pub(super) fn open_actions(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let picked = self.aim();
        let mut items = Vec::new();
        if self.view == View::Trash {
            if !picked.is_empty() && self.can_write() {
                items.push((Act::PutBack, "Put back".into()));
            }
            if !picked.is_empty() && self.owner() && self.online {
                items.push((Act::Purge, "Delete forever".into()));
            }
            if self.owner() && self.online && !self.trash.is_empty() {
                items.push((Act::EmptyTrash, "Empty trash".into()));
            }
            return self.open_menu(at, items, window, cx);
        }
        if self.view == View::Shared {
            if !picked.is_empty() {
                items.push((Act::Open, "Open".into()));
            }
            if self.whole["vault"].is_string() {
                items.push((Act::NewShare, "New shared folder".into()));
            }
            items.push((Act::JoinShare, "Join with a code".into()));
            return self.open_menu(at, items, window, cx);
        }
        if picked.is_empty() && !self.list.picked_jobs().is_empty() {
            items.push((Act::Transfer, SharedString::from("Show the transfer")));
        }
        if picked.is_empty() && self.can_verify_all() {
            items.push((Act::VerifyAll, "Verify all unverified".into()));
        }
        if let [e] = &picked[..] {
            let folder = is_folder(e);
            let open = self.list.folder == text(e, "id") && self.list.found.is_none();
            if (folder || self.online) && !open {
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
            if self.online && self.has_deck(&picked[0]) {
                items.push((Act::PlayOutside, SharedString::from("Play in another program")));
            }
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
            if matches!(&picked[..], [e] if self.can_unzip(e)) {
                items.push((Act::Unzip, "Unzip…".into()));
            }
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
        if self.links.able {
            items.push((Act::FromLink, "From a link".into()));
        }
        self.open_menu(at, items, window, cx);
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
            _ => String::new(),
        }
    }

    fn sign_of(act: &Act) -> &'static str {
        match act {
            Act::Go(_) | Act::UploadFolder => "folder",
            Act::Open => "open",
            Act::Preview => "eye",
            Act::Page(View::Transfers) | Act::Transfer => "transfers",
            Act::Page(View::Storage) | Act::Place => "storage",
            Act::Page(View::Devices) => "devices",
            Act::Page(_) => "settings",
            Act::Lock => "lock",
            Act::PutBack => "left",
            Act::Purge | Act::EmptyTrash | Act::Trash => "trash",
            Act::Verify | Act::VerifyAll => "check",
            Act::CopyName | Act::CopyPath => "copy",
            Act::Reveal => "folder-line",
            Act::Download => "download",
            Act::PlayOutside => "play",
            Act::Versions => "recent",
            Act::Rename => "pen",
            Act::Move | Act::ToVault => "move",
            Act::UploadFiles => "upload",
            Act::FromLink => "link",
            Act::Unzip => "folder",
            Act::MakePreviews => "image",
            Act::NewShare => "plus",
            Act::JoinShare | Act::Share => "people",
        }
    }

    /// The folders between the vault and the open one.
    pub(super) fn open_path(&mut self, at: Point<Pixels>, folders: &[(String, String)], window: &mut Window, cx: &mut Context<Self>) {
        let items = folders.iter().map(|(name, id)| (Act::Go(id.clone()), name.clone().into())).collect();
        self.open_menu(at, items, window, cx);
    }

    pub(super) fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        window.focus(&self.home(), cx);
        cx.notify();
    }

    pub(super) fn act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        // From a menu it is for what the menu was opened for.
        let aim = match self.menu.take() { Some(m) => m.aim, None => self.aim() };
        window.focus(&self.home(), cx);
        cx.notify();
        let one = aim.first().cloned();
        self.aimed = Some(aim.clone());
        self.act_on(act, one, aim, window, cx);
        self.aimed = None;
    }

    fn act_on(&mut self, act: Act, one: Option<Value>, aim: Vec<Value>, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            Act::Go(id) => self.open_folder(&id, window, cx),
            Act::UploadFiles => self.upload_dialog(false, cx),
            Act::UploadFolder => self.upload_dialog(true, cx),
            Act::FromLink => self.ask_link(cx),
            Act::Unzip => if let Some(e) = one { self.ask_unzip(&e, cx) },
            Act::Download => self.download(cx),
            Act::Move => self.show_move(cx),
            Act::Trash => {
                let ids: Vec<String> = aim.iter().map(|e| text(e, "id").into()).collect();
                self.leave_for(&ids, Some(window), cx);
                self.trash_items(aim, cx)
            }
            Act::Page(view) => self.go(view, cx),
            Act::Lock => self.ask_lock(window, cx),
            Act::PutBack => self.restore_marked(cx),
            Act::Purge => self.purge_many(false, cx),
            Act::EmptyTrash => self.purge_many(true, cx),
            Act::Transfer => self.go(View::Transfers, cx),
            Act::NewShare => self.ask_new_share(None, cx),
            Act::JoinShare => self.ask_join_share(cx),
            Act::ToVault => self.ask_share_move(cx),
            Act::Share => if let Some(e) = one { self.ask_new_share(Some((text(&e, "id").into(), text(&e, "name").into())), cx) },
            Act::VerifyAll => self.verify_all(cx),
            Act::CopyPath => self.copy_paths(cx),
            Act::Place => if let Some(e) = one { self.show_routing(&e, cx) },
            Act::MakePreviews => if let Some(e) = one { self.make_previews(self.list.path_of(&e), cx) },
            Act::Preview | Act::PlayOutside | Act::Verify | Act::CopyName | Act::Open | Act::Reveal | Act::Versions | Act::Rename => {
                let Some(e) = one else { return };
                match act {
                    Act::Open => self.open(&e, window, cx),
                    Act::Preview => self.preview(&e, window, cx),
                    Act::Verify => self.verify(&e, cx),
                    Act::CopyName => {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text(&e, "name").into()));
                        self.say("The name is copied.", cx);
                    }
                    Act::Reveal => {
                        self.open_folder(text(&e, "parent"), window, cx);
                        self.list.show(text(&e, "id"));
                    },
                    Act::PlayOutside => {
                        let path = self.list.path_of(&e);
                        self.play_elsewhere(&path, cx);
                    }
                    Act::Versions => self.show_versions(&e, cx),
                    _ => self.rename(&e, window, cx),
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
        let wide = m.items.iter().map(|(a, l)| self.wide(l, false, window) + self.wide(&Self::key_of(a), false, window)).fold(0., f32::max) + 66.;
        let wide = wide.clamp(208., 340.);
        let real = |n: f32| em(n).to_pixels(window.rem_size());
        let (w, h, edge) = (real(wide), real(m.items.len() as f32 * 28. + 10.), real(8.));
        let x = m.at.x.min(room.width - w - edge).max(edge);
        let y = m.at.y.min(room.height - h - edge).max(edge);
        let close = |button| (button, cx.listener(|this: &mut Self, _: &gpui::MouseDownEvent, w: &mut Window, cx| this.close_menu(w, cx)));
        let ((left, on_left), (right, on_right)) = (close(MouseButton::Left), close(MouseButton::Right));
        Some(
            div().id("menu-room").occlude().absolute().inset_0().on_mouse_down(left, on_left).on_mouse_down(right, on_right)
                .child(
                    div().id("menu").role(Role::Menu).aria_label("Actions").track_focus(&self.menu_focus).on_key_down(cx.listener(Self::menu_key))
                        .occlude().absolute().left(x).top(y).w(w).py(em(4.)).flex().flex_col().rounded(em(4.)).border_1().border_color(t.edge).bg(t.float()).shadow(theme::floats())
                        .children(m.items.iter().enumerate().map(|(i, (act, label))| {
                            let act = act.clone();
                            map::spot(div().id(("menu", i)), ("menu", i), label.clone()).role(Role::MenuItem).aria_label(label.clone()).aria_selected(m.on == i)
                                .when(m.on == i, |d| d.aria_active_descendant())
                                .relative().h(em(28.)).px(em(12.)).flex().items_center().gap(em(8.)).cursor_pointer()
                                .when(m.on == i, |d| d.bg(t.chosen()))
                                .hover(move |s| s.bg(theme::black(0.2)))
                                // What takes something away stands apart.
                                .when(i > 0 && matches!(act, Act::Trash | Act::Purge | Act::Lock), |d| d.border_t_1().border_color(theme::black(0.24)))
                                .on_click(cx.listener(move |this, _, w, cx| this.act(act.clone(), w, cx)))
                                .child(icon(Self::sign_of(&m.items[i].0), t.text))
                                .child(div().flex_1().min_w(em(0.)).truncate().child(label.clone()))
                                .child(div().flex_none().text_size(em(12.)).text_color(t.soft).child(Self::key_of(&m.items[i].0)))
                        })),
                )
                .into_any_element(),
        )
    }
}
