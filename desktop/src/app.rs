//! The surfaces of the window and what they ask of the daemon.

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_daemon::{ipc, paths::Paths};
use gpui::{
    AnyElement, App, Context, Entity, ExternalPaths, FocusHandle, FontWeight, Image, KeyBinding,
    KeyDownEvent, PathPromptOptions, Role, ScrollHandle, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window, actions, div, img, prelude::*, px, uniform_list,
};
use serde_json::{Value, json};

use crate::input::{FieldEvent, TextInput};
use crate::theme::Theme;
use crate::ui::{self, Flag, Kind, Mark, button, icon, icon_button, text};

// What the window holds, without its drawing.
mod dialogs;
mod list;
mod pictures;
mod requests;
mod trail;
// The surfaces.
mod browse;
mod daemon;
mod devices;
mod dialog;
mod files;
mod parts;
mod settings;
mod setup;
mod sidebar;
mod storage;
#[cfg(test)]
mod tests;
mod transfers;
mod trash;
mod uploads;

use browse::Menu;
use files::SKELETON;
use dialogs::{Clash, Dialogs, Modal};
use list::{By, Change, Folders, List, is_folder, key};
use parts::*;
use pictures::Pictures;
use requests::{Link, Reading, Requests};
use trail::{Place, Trail};

type El = AnyElement;
type Handler = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>;
type Reply = Result<Value, String>;

actions!(drive, [NextField, PreviousField, Search, Cancel, Back, Forward]);

pub fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NextField, None),
        KeyBinding::new("shift-tab", PreviousField, None),
        KeyBinding::new("ctrl-f", Search, None),
        KeyBinding::new("escape", Cancel, None),
        KeyBinding::new("alt-left", Back, None),
        KeyBinding::new("alt-right", Forward, None),
    ]);
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Files,
    Transfers,
    Trash,
    Devices,
    Storage,
    Settings,
}

/// What the daemon said last.
#[derive(Clone, PartialEq, Debug)]
enum Phase {
    Asking,
    NoDaemon(String),
    NoVault,
    Locked,
    Open,
}

#[derive(Clone, PartialEq)]
enum Setup {
    Choose,
    Create,
    Join,
    Waiting { code: String },
}

struct Fields {
    unlock: Entity<TextInput>,
    search: Entity<TextInput>,
    name: Entity<TextInput>,
    code: Entity<TextInput>,
    label: Entity<TextInput>,
    service: Entity<TextInput>,
    device: Entity<TextInput>,
    pass: Entity<TextInput>,
    again: Entity<TextInput>,
    source: Entity<TextInput>,
    vault: Entity<TextInput>,
    send: Entity<TextInput>,
    receive: Entity<TextInput>,
}

impl Fields {
    /// Every field, so that a lock leaves no text behind.
    fn all(&self) -> [&Entity<TextInput>; 13] {
        let f = self;
        [
            &f.unlock, &f.search, &f.name, &f.code, &f.label, &f.service, &f.device, &f.pass, &f.again, &f.source,
            &f.vault, &f.send, &f.receive,
        ]
    }
}

pub struct Drive {
    paths: Arc<Paths>,
    requests: Requests,
    link: Link,
    phase: Phase,
    /// The daemon starts again with another vault.
    moving: Option<Instant>,
    /// The button Lock was pressed and the daemon has not answered yet.
    locking: bool,
    /// Why the last lock failed.
    lock_failed: String,

    /// The daemon is a service of the session, or else this program.
    unit: bool,
    program: PathBuf,
    starting: Option<Instant>,
    /// What it said when it did not start.
    start_failed: String,

    // Before a vault is open.
    setup: Setup,
    setup_error: String,
    setup_busy: bool,
    /// Setting up lets the keyring of the session unlock this computer.
    keyring: bool,

    // What the daemon said.
    status: Value,
    online: bool,
    head: u64,
    vault: Value,
    folders: Folders,
    jobs: Vec<Value>,
    trash: Vec<Value>,
    devices: Vec<Value>,
    pairings: Vec<Value>,
    coverage: Value,
    access: Vec<Value>,
    plans: Value,
    /// Until the open surface was read: that it is being read, or why it
    /// could not be. It never says that something is empty before that.
    unread: Option<String>,

    // What the window shows of it.
    view: View,
    list: List,
    /// The folder to return to after a lock or a silence of the daemon.
    place: Option<String>,
    trail: Trail,
    /// When the folder that is being read was opened.
    opened: Instant,
    searching: bool,
    search_failed: String,
    pictures: Pictures<Arc<Image>>,
    grid: bool,
    panel: bool,
    unfolded: HashSet<String>,
    /// A page waits for one of its own actions.
    busy: bool,

    menu: Option<Menu>,
    dialogs: Dialogs,
    /// The dialog that has the focus, and what had it before.
    dialog_shown: Option<u64>,
    dialog_before: Option<FocusHandle>,
    dialog_scroll: ScrollHandle,
    toast: String,
    /// What takes back the change that the message names.
    undo: Option<Value>,
    /// The message is a failure, which stays until it is closed.
    toast_failed: bool,
    /// The pointer is on the message.
    toast_held: bool,
    toast_count: usize,
    /// What Ctrl+Z takes back, also when its message is gone.
    last_undo: Option<Value>,

    /// The list takes the focus back when a page closed.
    refocus: bool,
    list_focus: FocusHandle,
    menu_focus: FocusHandle,
    dialog_focus: FocusHandle,
    /// The window itself: it has the focus while nothing inside has it, so
    /// that the keyboard works from the first moment.
    root: FocusHandle,
    scroll: UniformListScrollHandle,
    fields: Fields,
}

impl Drive {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let paths = Paths::from_env().unwrap_or(Paths { state: PathBuf::new(), runtime: PathBuf::new() });
        let mut this = Self::at(paths, window, cx);
        this.unit = setup::has_unit();
        this
    }

    /// The window of the daemon at `paths`.
    fn at(paths: Paths, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |label: &str, hint: &str, hidden, cx: &mut Context<Self>| {
            cx.new(|cx| TextInput::new(label, hint, hidden, cx))
        };
        let fields = Fields {
            unlock: field("Unlock passphrase", "", true, cx),
            search: field("Search this vault", "Search this vault", false, cx),
            name: field("Name", "", false, cx),
            code: field("Code on the new device", "XXXXX XXXXX XXXXX XXXXX", false, cx),
            label: field("Name for the device", "", false, cx),
            service: field("Address of the service", "https://drive.example", false, cx),
            device: field("Name of this device", "", false, cx),
            pass: field("Unlock passphrase", "", true, cx),
            again: field("Repeat it", "", true, cx),
            vault: field("Name of the vault", "My files", false, cx),
            source: field("Folder with a copy of the storage", "/mnt/copy", false, cx),
            send: field("Most to send, in MB per second", "No limit", false, cx),
            receive: field("Most to receive, in MB per second", "No limit", false, cx),
        };
        for (f, submit) in [
            (&fields.unlock, Self::unlock as fn(&mut Self, &mut Window, &mut Context<Self>)),
            (&fields.name, Self::confirm_name),
            (&fields.again, |this, window, cx| {
                if !this.setup_busy {
                    this.enroll(this.setup == Setup::Create, window, cx);
                }
            }),
            (&fields.service, |this, _, cx| {
                let service = this.fields.service.read(cx).text().trim().to_string();
                this.sign_in(service, cx);
            }),
            (&fields.vault, |this, _, cx| this.name_vault(cx)),
            (&fields.source, |this, _, cx| this.add_source(cx)),
            (&fields.send, |this, _, cx| this.set_limits(cx)),
            (&fields.receive, |this, _, cx| this.set_limits(cx)),
            (&fields.search, |this, window, cx| window.focus(&this.list_focus.clone(), cx)),
        ] {
            cx.subscribe_in(f, window, move |this, _, e: &FieldEvent, window, cx| {
                if matches!(e, FieldEvent::Submitted) {
                    submit(this, window, cx);
                }
            })
            .detach();
        }
        cx.subscribe(&fields.search, |this, _, e: &FieldEvent, cx| {
            if matches!(e, FieldEvent::Changed) {
                this.list.search_changes();
                this.search_soon(cx);
            }
        })
        .detach();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
        let kept = std::fs::read(paths.state.join("window.json")).ok();
        let grid = kept.and_then(|b| serde_json::from_slice::<Value>(&b).ok()).is_some_and(|v| v["grid"] == true);
        let mut this = Self {
            paths: Arc::new(paths),
            requests: Requests::default(),
            link: Link::default(),
            phase: Phase::Asking,
            moving: None,
            locking: false,
            lock_failed: String::new(),
            unit: false,
            program: setup::program(),
            starting: None,
            start_failed: String::new(),
            setup: Setup::Choose,
            setup_error: String::new(),
            setup_busy: false,
            keyring: true,
            status: Value::Null,
            online: false,
            head: 0,
            vault: Value::Null,
            folders: Folders::default(),
            jobs: Vec::new(),
            trash: Vec::new(),
            devices: Vec::new(),
            pairings: Vec::new(),
            coverage: Value::Null,
            access: Vec::new(),
            plans: Value::Null,
            unread: None,
            view: View::Files,
            list: List::default(),
            place: None,
            trail: Trail::default(),
            opened: Instant::now(),
            searching: false,
            search_failed: String::new(),
            pictures: Pictures::new(),
            grid,
            panel: false,
            unfolded: HashSet::new(),
            busy: false,
            menu: None,
            dialogs: Dialogs::default(),
            dialog_shown: None,
            dialog_before: None,
            dialog_scroll: ScrollHandle::new(),
            toast: String::new(),
            undo: None,
            toast_failed: false,
            toast_held: false,
            toast_count: 0,
            last_undo: None,
            refocus: false,
            list_focus: cx.focus_handle().tab_stop(true),
            menu_focus: cx.focus_handle(),
            dialog_focus: cx.focus_handle(),
            root: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            fields,
        };
        this.watch(window, cx);
        this
    }

    fn can_write(&self) -> bool {
        self.vault["contribute"] == true && self.online
    }

    /// What the owner calls the vault.
    fn title(&self) -> String {
        match self.vault["name"].as_str() {
            Some(n) => n.to_string(),
            None => format!("Vault {}", text(&self.vault, "vaultId").get(..8).unwrap_or("")),
        }
    }

    fn owner(&self) -> bool {
        self.vault["owner"] == true
    }

    /// Escape: closes the topmost thing, and nothing behind it.
    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            window.focus(&self.list_focus.clone(), cx);
        } else if self.dialogs.is_open() {
            self.dialogs.dismiss();
        } else {
            if !self.fields.search.read(cx).text().is_empty() {
                self.fields.search.update(cx, |f, cx| f.set("", None, cx));
            } else if self.panel {
                self.panel = false;
            } else {
                self.list.selected.clear();
            }
            self.refocus = true;
        }
        cx.notify();
    }

    /// True while a dialog or a menu is above the page: the keys are its.
    fn covered(&self) -> bool {
        self.dialogs.is_open() || self.menu.is_some()
    }

    /// Tab goes round inside an open dialog and never behind it.
    fn tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            return;
        }
        if back { window.focus_prev(cx) } else { window.focus_next(cx) }
        let dialog = self.dialog_focus.clone();
        if !self.dialogs.is_open() || dialog.contains_focused(window, cx) {
            return;
        }
        window.focus(&dialog, cx);
        let mut stops = Vec::new();
        loop {
            window.focus_next(cx);
            let Some(at) = window.focused(cx) else { break };
            if !dialog.contains_focused(window, cx) || stops.contains(&at) {
                break;
            }
            stops.push(at);
            if !back {
                return;
            }
        }
        window.focus(stops.last().unwrap_or(&dialog), cx);
    }

    /// Puts the keyboard where it belongs: into a dialog that opened, and
    /// back to where it was after the last one.
    fn settle_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.dialogs.number();
        let refocus = std::mem::take(&mut self.refocus);
        if now != self.dialog_shown {
            if self.dialog_shown.is_none() {
                self.dialog_before = window.focused(cx);
            }
            self.dialog_shown = now;
            self.dialog_scroll = ScrollHandle::new();
            let to = match self.dialogs.open().map(|o| &o.modal) {
                Some(Modal::NewFolder | Modal::Rename { .. }) => self.fields.name.read(cx).focus_handle_of(),
                Some(Modal::Approve { .. }) => self.fields.code.read(cx).focus_handle_of(),
                Some(Modal::AddAccess) => self.fields.source.read(cx).focus_handle_of(),
                Some(_) => self.dialog_focus.clone(),
                None => self.dialog_before.take().filter(|f| f.is_rendered(window)).unwrap_or_else(|| self.home()),
            };
            window.focus(&to, cx);
        } else if now.is_none() && (refocus || window.focused(cx).is_none()) {
            window.focus(&if refocus { self.home() } else { self.root.clone() }, cx);
        }
    }

    /// What has the focus when nothing else asks for it.
    fn home(&self) -> FocusHandle {
        if self.phase == Phase::Open && self.view == View::Files { self.list_focus.clone() } else { self.root.clone() }
    }

    /// Takes pictures that went out of every cache, with their decoded form.
    fn drop_pictures(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for p in self.pictures.take_gone() {
            if let Some(decoded) = p.clone().get_render_image(window, cx) {
                cx.drop_image(decoded, Some(window));
            }
            p.remove_asset(cx);
        }
    }

    fn page(&self, t: Theme, title: &str, actions: Vec<El>, body: Vec<El>, cx: &mut Context<Self>) -> El {
        div().flex_1().min_w(px(0.)).h_full().flex().flex_col()
            .child(bar(t).pl(px(8.)).child(self.ways(t, cx)).child(div().flex_1().child(heading(title, 15.))).children(actions))
            .child(div().id("page").overflow_y_scroll().flex_1().px(px(16.)).pt(px(20.)).pb(px(80.)).child(div().max_w(px(860.)).flex().flex_col().gap(px(10.)).children(body)))
            .into_any_element()
    }

    fn field(&self, t: Theme, label: &str, f: &Entity<TextInput>) -> El {
        div().flex().flex_col().gap(px(4.)).child(div().text_color(t.text_2).child(label.to_string())).child(f.clone()).into_any_element()
    }

    fn banner(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let failing = self.access.iter().find(|a| a["lastCheck"]["passed"] == false);
        let ended = !self.online && self.status["account"]["signedIn"] != true;
        let service = text(&self.status, "service").to_string();
        if self.link.is_silent() {
            let words = "Connecting again to the background service of this computer.";
            return Some(div().id("banner").role(Role::Status).aria_label(words).px(px(16.)).py(px(8.)).text_color(t.text_2).border_b_1().border_color(t.border).child(words).into_any_element());
        }
        let (color, words) = if !self.lock_failed.is_empty() {
            (t.failure, format!("This computer is not locked: {}", self.lock_failed))
        } else if let Some(w) = self.status["securityWarning"].as_str() {
            (t.warning, format!("{}. Do not trust this service until you know why.", ui::sentence(w)))
        } else if ended {
            (t.pending, "The account session ended. Transfers wait until you sign in; the vault stays unlocked.".to_string())
        } else if !self.online {
            (t.pending, "The service is unreachable. Transfers wait and go on by themselves.".to_string())
        } else if let Some(a) = failing {
            (t.failure, format!("The check of {} failed. See Storage and copies.", text(a, "source")))
        } else {
            return None;
        };
        Some(div().id("banner").role(Role::Alert).aria_label(words.clone()).flex().items_center().gap(px(10.)).px(px(16.)).py(px(8.)).bg(color.opacity(0.12)).border_b_1().border_color(t.border).child(icon("warn", color)).child(div().flex_1().child(words))
            .when(!self.lock_failed.is_empty(), |d| d.child(icon_button(t, "lock-failed", "close", "Close", cx.listener(|this, _, _, cx| {
                this.lock_failed.clear();
                cx.notify();
            }))))
            .when(ended, |d| d.child(button(t, "sign-in-again", "Sign in", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.sign_in(service.clone(), cx)))))
            .into_any_element())
    }
}

impl Render for Drive {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::of(window.appearance());
        let open = self.phase == Phase::Open;
        self.drop_pictures(window, cx);
        self.settle_focus(window, cx);
        let body: El = if open {
            let view = match self.view {
                View::Files => {
                    let files = self.files(t, window, cx);
                    div().flex_1().min_w(px(0.)).h_full().flex().flex_col()
                        .child(self.toolbar(t, cx))
                        .child(div().flex_1().min_h(px(0.)).flex().child(files).when(self.panel, |d| d.child(self.side(t, cx))))
                        .into_any_element()
                }
                View::Transfers => self.transfers(t, cx),
                View::Trash => self.trash_page(t, cx),
                View::Devices => self.devices_page(t, cx),
                View::Storage => self.storage_page(t, cx),
                View::Settings => self.settings_page(t, cx),
            };
            div().size_full().flex().child(self.sidebar(t, cx))
                .child(div().flex_1().min_w(px(0.)).h_full().flex().flex_col().children(self.banner(t, cx)).child(view))
                .into_any_element()
        } else {
            self.gate(t, cx)
        };
        div()
            .id("window")
            .track_focus(&self.root)
            .role(Role::Application)
            .aria_label("Drive")
            .relative()
            .size_full()
            .bg(t.background)
            .text_color(t.text)
            .font_family("Inter")
            .text_size(px(13.))
            .line_height(px(19.))
            .on_action(cx.listener(|this, _: &NextField, window, cx| this.tab(false, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousField, window, cx| this.tab(true, window, cx)))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                if this.phase == Phase::Open && !this.covered() {
                    let f = this.fields.search.read(cx).focus_handle_of();
                    window.focus(&f, cx);
                }
            }))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(|this, _: &Back, window, cx| this.travel(true, window, cx)))
            .on_action(cx.listener(|this, _: &Forward, window, cx| this.travel(false, window, cx)))
            .on_mouse_down(gpui::MouseButton::Navigate(gpui::NavigationDirection::Back), cx.listener(|this, _, window, cx| this.travel(true, window, cx)))
            .on_mouse_down(gpui::MouseButton::Navigate(gpui::NavigationDirection::Forward), cx.listener(|this, _, window, cx| this.travel(false, window, cx)))
            .child(body)
            .children(self.dialog(t, window, cx))
            .children(self.menu_view(t, window, cx))
            .when(!self.toast.is_empty(), |d| {
                d.child(div().absolute().bottom(px(18.)).left(px(if open { 240. } else { 0. })).right_0().flex().justify_center().child(
                    div().id("toast").role(Role::Status).aria_label(self.toast.clone()).px(px(14.)).py(px(9.)).max_w(px(560.)).rounded(px(6.)).bg(t.text).text_color(t.background).shadow_lg().flex().items_center().gap(px(12.)).child(self.toast.clone())
                        .on_hover(cx.listener(|this, on: &bool, _, _| this.toast_held = *on))
                        .when(self.undo.is_some(), |d| d.child(button(t, "undo", "Undo", Kind::Plain, true, cx.listener(|this, _, _, cx| this.undo_last(cx))).text_color(t.text)))
                        .when(self.toast_failed, |d| d.child(button(t, "toast-close", "Close", Kind::Plain, true, cx.listener(|this, _, _, cx| {
                            this.close_toast();
                            cx.notify();
                        })).text_color(t.text)))))
            })
    }
}
