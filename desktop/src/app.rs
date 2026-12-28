//! The surfaces of the window and what they ask of the daemon.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_daemon::{ipc, paths::Paths};
use gpui::{
    AnyElement, App, Context, Entity, ExternalPaths, FocusHandle, FontWeight, Image,
    KeyDownEvent, ListState, PathPromptOptions, Role, ScrollHandle, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window, div, img, prelude::*, px, uniform_list,
};
use serde_json::{Value, json};

use crate::input::{FieldEvent, Look, TextInput};
use crate::keys::{self, InList, *};
use crate::map;
use crate::theme::{self, Theme};
use crate::ui::{self, Flag, Kind, Mark, button, em, icon, icon_button, text};

// What the window holds, without its drawing.
mod dialogs;
mod list;
mod pictures;
mod play;
mod requests;
mod routing;
mod trail;
// The surfaces.
mod account;
mod browse;
mod changes;
mod chooser;
mod columns;
mod daemon;
mod decide;
mod deployment;
mod devices;
mod dialog;
mod drag;
mod events;
mod files;
mod frame;
mod help;
mod kit;
mod limit;
mod links;
mod local;
mod old;
mod parts;
mod settings;
mod saved;
mod scrub;
mod setup;
mod shares;
mod storage;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod pages_test;
#[cfg(test)]
mod account_test;
#[cfg(test)]
mod columns_test;
#[cfg(test)]
mod links_test;
#[cfg(test)]
mod shares_test;
mod transfers;
mod trash;
mod uploading;
mod uploads;
mod upper;
mod verifying;
mod worker;

use browse::Menu;
use changes::{Naming, Step, Toast};
use files::SKELETON;
use frame::{FOOT, Peek};
use dialogs::{Clash, Dialogs, KitUse, Modal};
use list::{By, Change, Folders, List, is_folder, is_job, key};
use parts::*;
pub use saved::{First, Start, read, start};
use pictures::Pictures;
use requests::{Link, Reading, Requests};
use transfers::moves;
use trail::{Place, Trail};

type El = AnyElement;
type Handler = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>;
type Reply = Result<Value, String>;

#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Files,
    /// The newest files of the whole vault, in the same list.
    Recent,
    Transfers,
    Trash,
    Devices,
    /// Who has access to the shared folder on screen.
    People,
    Storage,
    Settings,
    /// The shared folders, as a list of its own.
    Shared,
    Help,
}

impl View {
    /// It shows a list in the two halves.
    fn lists(self) -> bool {
        matches!(self, View::Files | View::Recent | View::Shared | View::Trash)
    }

    /// The list is of files that have pictures.
    fn browses(self) -> bool {
        matches!(self, View::Files | View::Recent)
    }

    /// It stands beside the list of the settings.
    fn is_settings(self) -> bool {
        matches!(self, View::Settings | View::Devices | View::Storage | View::People | View::Help)
    }

    fn title(self) -> &'static str {
        match self {
            View::Files => "Files",
            View::Recent => "Recent",
            View::Transfers => "Transfers",
            View::Trash => "Trash",
            View::Devices => "Devices",
            View::People => "People",
            View::Storage => "Storage and copies",
            View::Settings => "Settings",
            View::Shared => "Shared",
            View::Help => "Help",
        }
    }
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

#[derive(Clone)]
struct Fields {
    unlock: Entity<TextInput>,
    search: Entity<TextInput>,
    name: Entity<TextInput>,
    /// The name in the row of an item.
    rename: Entity<TextInput>,
    code: Entity<TextInput>,
    label: Entity<TextInput>,
    service: Entity<TextInput>,
    device: Entity<TextInput>,
    pass: Entity<TextInput>,
    again: Entity<TextInput>,
    source: Entity<TextInput>,
    /// The folder of the vault that is kept the same as a local one.
    sync_to: Entity<TextInput>,
    /// A file of the web, and its name in the vault.
    link: Entity<TextInput>,
    link_name: Entity<TextInput>,
    vault: Entity<TextInput>,
    send: Entity<TextInput>,
    receive: Entity<TextInput>,
    /// How many parts move at once.
    parts: Entity<TextInput>,
    filter: Entity<TextInput>,
    present: Entity<TextInput>,
    fresh: Entity<TextInput>,
    repeat: Entity<TextInput>,
    kit: Entity<TextInput>,
    endpoint: Entity<TextInput>,
    region: Entity<TextInput>,
    access: Entity<TextInput>,
    secret: Entity<TextInput>,
    end: Entity<TextInput>,
    confirm: Entity<TextInput>,
    kit_pass: Entity<TextInput>,
    kit_again: Entity<TextInput>,
    /// How many earlier versions, or for how many days.
    limit: Entity<TextInput>,
    /// The code of an invitation to a shared folder.
    invite: Entity<TextInput>,
    // The limits of a worker.
    work_cores: Entity<TextInput>,
    work_memory: Entity<TextInput>,
    work_disk: Entity<TextInput>,
    work_hours: Entity<TextInput>,
    // The page of an old vault.
    old_kit: Entity<TextInput>,
    old_pass: Entity<TextInput>,
    old_source: Entity<TextInput>,
    old_endpoint: Entity<TextInput>,
    old_region: Entity<TextInput>,
    old_access: Entity<TextInput>,
    old_secret: Entity<TextInput>,
    old_to: Entity<TextInput>,
}

impl Fields {
    /// Every field, so that a lock leaves no text behind.
    fn all(&self) -> [&Entity<TextInput>; 41] {
        let f = self;
        [
            &f.unlock, &f.search, &f.name, &f.rename, &f.code, &f.label, &f.service, &f.device, &f.pass, &f.again, &f.source,
            &f.vault, &f.send, &f.receive, &f.parts, &f.filter, &f.present, &f.fresh, &f.repeat, &f.kit, &f.endpoint,
            &f.region, &f.access, &f.secret, &f.end, &f.confirm,
            &f.kit_pass, &f.kit_again, &f.limit, &f.invite, &f.sync_to, &f.link, &f.link_name,
            &f.old_kit, &f.old_pass, &f.old_source, &f.old_endpoint, &f.old_region, &f.old_access, &f.old_secret, &f.old_to,
        ]
    }

    /// What a dialog asked for in secret. It goes when the dialog does.
    fn secrets(&self) -> [&Entity<TextInput>; 6] {
        [&self.present, &self.fresh, &self.repeat, &self.kit, &self.access, &self.secret]
    }
}

/// Where the daemon of this user keeps its files.
pub fn paths() -> Paths {
    Paths::from_env().unwrap_or(Paths { state: PathBuf::new(), runtime: PathBuf::new() })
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
    /// It may start in the session of the person.
    session: bool,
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
    /// The kit of a new vault gets a passphrase of its own.
    protect: bool,
    /// The versions of finished uploads that the vault still has, for the
    /// marks of their rows.
    held: HashMap<String, Value>,
    links: links::Links,
    verifying: verifying::Verifying,
    /// How the vault is deployed, or what a new one can choose.
    deployment: deployment::Deployment,
    /// The person wants another service than the one of the session.
    elsewhere: bool,
    /// What the service says of itself and of the account.
    service: Value,
    service_asked: Option<Instant>,

    // What the daemon said.
    /// The state of the vault on screen, made from `whole`.
    status: Value,
    /// What the daemon said of the whole computer.
    whole: Value,
    /// The shared folder on screen; none for the own vault.
    shared: Option<String>,
    /// What the own vault is called, while a shared folder is on screen.
    own_name: String,
    people: Vec<Value>,
    online: bool,
    head: u64,
    vault: Value,
    folders: Folders,
    jobs: Vec<Value>,
    trash: Vec<Value>,
    devices: Vec<Value>,
    pairings: Vec<Value>,
    coverage: Value,
    /// The account at the service, which is not the vault.
    account: account::Account,
    access: Vec<Value>,
    /// The last check of all read paths as one archive.
    together: Value,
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
    /// How much of the content of files the search knows.
    index: Value,
    /// The folder that was asked about, and what others upload into it.
    uploading: (String, Vec<uploading::Upload>),
    pictures: Pictures<Arc<Image>>,
    /// Why some have none, which waiting does not change.
    unpictured: HashMap<String, String>,
    /// The measures of the scrub sheets among the pictures.
    sheets: HashMap<String, Value>,
    /// The video that plays in the window.
    player: play::Player,
    /// The one column of a narrow window shows tiles.
    grid: bool,
    /// The upper half does, and not a list.
    tiles: bool,
    /// The height of the columns, once a person chose one.
    low: Option<f32>,
    /// The height that the banners take.
    bars: std::rc::Rc<std::cell::Cell<f32>>,
    /// The preview is larger than its room.
    enlarged: bool,
    /// The preview lies over the whole window.
    full: bool,
    full_focus: FocusHandle,
    /// Several are selected from the tiles, which stay.
    from_tiles: bool,
    /// The words of a search one goes back to, and its opened match.
    found_again: Option<(String, String)>,
    /// The pointer is over the columns, and over the tiles.
    over: [bool; 2],
    /// Each press selects one more, in a narrow window.
    selecting: bool,
    tile_focus: FocusHandle,
    tile_scroll: UniformListScrollHandle,
    /// The folders that were read, by identifier, and those being read.
    shelves: HashMap<String, Value>,
    shelving: HashSet<String>,
    /// Where each folder is scrolled to, and the item the keyboard was on.
    scrolls: HashMap<String, UniformListScrollHandle>,
    marks: HashMap<String, String>,
    /// The way that each column showed last.
    shown_way: HashMap<usize, String>,
    columns_scroll: ScrollHandle,
    /// The open folder comes into view with the next frame.
    to_end: bool,
    /// The item of the last press, so that a double click is on one item.
    clicked: String,
    /// So many rows go with Page up and Page down.
    page_rows: usize,
    naming: Option<Naming>,
    peek: Option<Peek>,
    peek_count: usize,
    /// What the action that is just chosen is for.
    aimed: Option<Vec<Value>>,
    /// The actions of the pages that are under way, each by its name: what
    /// one of them does disables only the control that started it.
    running: HashSet<String>,
    /// The width of the window, as the last frame had it, in the units of
    /// [`em`]: larger text leaves less room.
    width: f32,
    height: f32,
    /// How much larger than at first everything is: what the system asks for
    /// text, times what the person chose here in percent.
    scale: f32,
    zoom: u32,
    /// The checks that this window asked for, by version.
    checked: HashMap<String, Value>,
    /// Downloads that this window started and that have not all ended.
    batches: Vec<transfers::Batch>,
    /// Uploads whose files are being read.
    gathering: Vec<uploads::Gathering>,
    /// Where the transfers are scrolled to.
    transfer_rows: ListState,
    /// The rows of the transfers as they show, and whether the pointer is
    /// over them. They keep their places while it is.
    transfer_order: Vec<transfers::Line>,
    transfers_pointed: bool,
    /// The folder that the pointer rests on with items.
    hovered: Option<(String, Instant)>,
    /// What the daemon said when it changed the jobs last.
    jobs_seen: String,
    /// The recovery key that is being replaced, and where its kit is.
    recovery: Value,
    new_kit: Option<PathBuf>,
    /// The rule for earlier versions.
    limit: Value,
    /// An old vault that is restored or comes into this one.
    old: old::Old,
    /// What the owner has to decide about the history.
    history: Value,
    history_failed: String,
    /// When a request to join ends, and what the last look at it said.
    join_ends: i64,
    /// Which wait for an approval counts: the newest.
    join_wait: u64,
    join_problem: String,
    /// After the vault was set aside the person goes on to join again.
    rejoin: bool,
    /// The forms and the order as the last frame had them.
    shape: (bool, (By, bool), bool),
    /// The page to open after the unlock.
    wanted: Option<View>,
    /// What the whole trash holds, in bytes.
    trash_size: u64,
    /// The search looks only below the open folder.
    only_here: bool,
    /// How often the window changed its shape.
    moved: usize,
    newest: saved::Newest,
    /// What this computer calls itself.
    host: String,
    #[cfg(test)]
    frames: usize,

    menu: Option<Menu>,
    dialogs: Dialogs,
    /// The dialog that has the focus, and what had it before.
    dialog_shown: Option<u64>,
    dialog_before: Option<FocusHandle>,
    dialog_scroll: ScrollHandle,
    chooser_scroll: ScrollHandle,
    chooser_rows: ScrollHandle,
    /// The changes that can be taken back, the last one first.
    steps: Vec<Step>,
    step_count: usize,
    toasts: Vec<Toast>,
    /// The pointer is on a message.
    toast_held: bool,
    toast_count: usize,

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
    pub fn new(first: First, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::at(paths(), first, window, cx)
    }

    /// The window of the daemon at `paths`.
    fn at(paths: Paths, first: First, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |label: &str, hint: &str, hidden, cx: &mut Context<Self>| {
            cx.new(|cx| TextInput::new(label, hint, hidden, cx))
        };
        let fields = Fields {
            unlock: field("Unlock passphrase", "", true, cx),
            search: cx.new(|cx| TextInput::new("Search this vault", "Search", false, cx).looks(Look::Bare)),
            name: field("Name", "", false, cx),
            rename: cx.new(|cx| TextInput::new("Name", "", false, cx).looks(Look::Paper)),
            code: field("Code on the new device", "XXXXX XXXXX XXXXX XXXXX", false, cx),
            label: field("Name for the device", "", false, cx),
            service: field("Address of the service", "https://drive.example", false, cx),
            device: field("Name of this device", "", false, cx),
            pass: field("Unlock passphrase", "", true, cx),
            again: field("Repeat it", "", true, cx),
            vault: field("Name of the vault", "My files", false, cx),
            source: field("Folder with a copy of the storage", "/mnt/copy", false, cx),
            sync_to: field("Folder of the vault", "/Documents", false, cx),
            link: field("Link to a file", "https://", false, cx),
            link_name: field("Name", "", false, cx),
            send: field("Most to send, in MB per second", "No limit", false, cx),
            receive: field("Most to receive, in MB per second", "No limit", false, cx),
            parts: field("Parts that move at once", "4", false, cx),
            filter: cx.new(|cx| TextInput::new("Find a folder", "Find a folder", false, cx).looks(Look::Bare)),
            present: field("Present passphrase", "", true, cx),
            fresh: field("New passphrase", "", true, cx),
            repeat: field("Repeat it", "", true, cx),
            kit: field("Passphrase of the kit", "", true, cx),
            endpoint: field("Address of the storage", "https://s3.example.com", false, cx),
            region: field("Region", "Only if the storage needs one", false, cx),
            access: field("Access key", "", false, cx),
            secret: field("Secret key", "", true, cx),
            end: field("The end that the other device shows", "Revision and digest", false, cx),
            confirm: field("Words that confirm it", "", false, cx),
            kit_pass: field("Kit passphrase", "", true, cx),
            kit_again: field("Repeat the kit passphrase", "", true, cx),
            limit: field("How many", "", false, cx),
            invite: field("Code of the invitation", "share-…", false, cx),
            work_cores: field("No limit", "", false, cx),
            work_memory: field("No limit", "", false, cx),
            work_disk: field("No limit", "", false, cx),
            work_hours: field("Always", "", false, cx),
            old_kit: field("Recovery kit", "The file that was saved", false, cx),
            old_pass: field("Passphrase of the kit", "", true, cx),
            old_source: field("Storage of the vault", "/mnt/copy", false, cx),
            old_endpoint: field("Address of the storage", "https://s3.example.com", false, cx),
            old_region: field("Region", "Only if the storage needs one", false, cx),
            old_access: field("Access key", "", false, cx),
            old_secret: field("Secret key", "", true, cx),
            old_to: field("Folder to restore into", "", false, cx),
        };
        for (f, submit) in [
            (&fields.unlock, Self::unlock as fn(&mut Self, &mut Window, &mut Context<Self>)),
            (&fields.device, |this, window, cx| if this.dialogs.is_open() {
                this.enter(&this.fields.device.clone(), window, cx)
            } else {
                { let f = this.fields.clone(); this.next_field(&[&f.pass, &f.again], window, cx) }
            }),
            (&fields.pass, |this, window, cx| { let f = this.fields.clone(); this.next_field(&[&f.again], window, cx) }),
            (&fields.again, |this, window, cx| if this.protect && this.setup == Setup::Create {
                { let f = this.fields.clone(); this.next_field(&[&f.kit_pass, &f.kit_again], window, cx) }
            } else {
                this.enroll(this.setup == Setup::Create, window, cx)
            }),
            (&fields.kit_pass, |this, window, cx| { let f = this.fields.clone(); this.next_field(&[&f.kit_again], window, cx) }),
            (&fields.kit_again, |this, window, cx| this.enroll(true, window, cx)),
            (&fields.service, |this, window, cx| this.go_to_service(window, cx)),
            (&fields.name, |this, window, cx| this.enter(&this.fields.name.clone(), window, cx)),
            (&fields.code, |this, window, cx| this.enter(&this.fields.code.clone(), window, cx)),
            (&fields.label, |this, window, cx| this.enter(&this.fields.label.clone(), window, cx)),
            (&fields.source, |this, window, cx| this.enter(&this.fields.source.clone(), window, cx)),
            (&fields.sync_to, |this, window, cx| this.enter(&this.fields.sync_to.clone(), window, cx)),
            (&fields.link, |this, window, cx| this.enter(&this.fields.link.clone(), window, cx)),
            (&fields.link_name, |this, window, cx| this.enter(&this.fields.link_name.clone(), window, cx)),
            (&fields.send, |this, window, cx| this.enter(&this.fields.send.clone(), window, cx)),
            (&fields.receive, |this, window, cx| this.enter(&this.fields.receive.clone(), window, cx)),
            (&fields.parts, |this, window, cx| this.enter(&this.fields.parts.clone(), window, cx)),
            (&fields.filter, |this, window, cx| this.finish_dialog(window, cx)),
            (&fields.present, |this, window, cx| this.enter(&this.fields.present.clone(), window, cx)),
            (&fields.fresh, |this, window, cx| this.enter(&this.fields.fresh.clone(), window, cx)),
            (&fields.repeat, |this, window, cx| this.enter(&this.fields.repeat.clone(), window, cx)),
            (&fields.kit, |this, window, cx| this.enter(&this.fields.kit.clone(), window, cx)),
            (&fields.endpoint, |this, window, cx| this.enter(&this.fields.endpoint.clone(), window, cx)),
            (&fields.region, |this, window, cx| this.enter(&this.fields.region.clone(), window, cx)),
            (&fields.access, |this, window, cx| this.enter(&this.fields.access.clone(), window, cx)),
            (&fields.secret, |this, window, cx| this.enter(&this.fields.secret.clone(), window, cx)),
            (&fields.end, |this, window, cx| this.enter(&this.fields.end.clone(), window, cx)),
            (&fields.confirm, |this, window, cx| this.enter(&this.fields.confirm.clone(), window, cx)),
            (&fields.limit, |this, window, cx| this.enter(&this.fields.limit.clone(), window, cx)),
            (&fields.invite, |this, window, cx| if this.dialogs.is_open() {
                this.enter(&this.fields.invite.clone(), window, cx)
            } else {
                this.accept_account(cx)
            }),
            (&fields.old_kit, |this, window, cx| this.old_enter(&this.fields.old_kit.clone(), window, cx)),
            (&fields.old_pass, |this, window, cx| this.old_enter(&this.fields.old_pass.clone(), window, cx)),
            (&fields.old_source, |this, window, cx| this.old_enter(&this.fields.old_source.clone(), window, cx)),
            (&fields.old_endpoint, |this, window, cx| this.old_enter(&this.fields.old_endpoint.clone(), window, cx)),
            (&fields.old_region, |this, window, cx| this.old_enter(&this.fields.old_region.clone(), window, cx)),
            (&fields.old_access, |this, window, cx| this.old_enter(&this.fields.old_access.clone(), window, cx)),
            (&fields.old_secret, |this, window, cx| this.old_enter(&this.fields.old_secret.clone(), window, cx)),
            (&fields.old_to, |this, window, cx| this.old_enter(&this.fields.old_to.clone(), window, cx)),
            (&fields.vault, |this, window, cx| if this.phase == Phase::NoVault {
                { let f = this.fields.clone(); this.next_field(&[&f.device, &f.pass], window, cx) }
            } else {
                this.name_vault(cx)
            }),
            (&fields.search, |this, window, cx| window.focus(&this.list_focus.clone(), cx)),
            (&fields.rename, |this, _, cx| this.keep_name(false, cx)),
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
        cx.subscribe(&fields.rename, |this, _, e: &FieldEvent, cx| {
            if matches!(e, FieldEvent::Changed) {
                this.name_changes(cx);
            }
        })
        .detach();
        cx.subscribe(&fields.filter, |this, _, e: &FieldEvent, cx| {
            if matches!(e, FieldEvent::Changed) {
                this.filter_folders(cx);
            }
        })
        .detach();
        // The fields of a bucket show as soon as one is named.
        for f in [&fields.source, &fields.old_source, &fields.old_to] {
            cx.observe(f, |_, _, cx| cx.notify()).detach();
        }
        cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
        let here = cx.weak_entity();
        cx.on_text_scale_factor_change(move |cx| { here.update(cx, |_, cx| cx.notify()).ok(); }).detach();
        cx.observe_window_bounds(window, |this, window, cx| this.keep_later(window, cx)).detach();
        // Words such as "5 min ago" go on while nothing else does.
        cx.observe_window_activation(window, |_, _, cx| cx.notify()).detach();
        let kept = first.shape;
        let mut list = List::default();
        list.sort = kept.sort;
        let mut this = Self {
            paths: Arc::new(paths),
            requests: Requests::default(),
            link: Link::default(),
            phase: Phase::Asking,
            moving: None,
            locking: false,
            lock_failed: String::new(),
            unit: first.unit,
            session: setup::uses_session(),
            program: first.program,
            starting: None,
            start_failed: String::new(),
            setup: Setup::Choose,
            setup_error: String::new(),
            setup_busy: false,
            keyring: true,
            protect: false,
            deployment: Default::default(),
            held: HashMap::new(),
            links: Default::default(),
            verifying: Default::default(),
            elsewhere: false,
            service: Value::Null,
            service_asked: None,
            status: Value::Null,
            whole: Value::Null,
            shared: None,
            own_name: String::new(),
            people: Vec::new(),
            online: false,
            head: 0,
            vault: Value::Null,
            folders: Folders::default(),
            jobs: Vec::new(),
            trash: Vec::new(),
            devices: Vec::new(),
            pairings: Vec::new(),
            coverage: Value::Null,
            account: Default::default(),
            access: Vec::new(),
            together: Value::Null,
            plans: Value::Null,
            unread: None,
            view: View::Files,
            only_here: false,
            wanted: None,
            trash_size: 0,
            list,
            place: None,
            trail: Trail::default(),
            opened: Instant::now(),
            searching: false,
            search_failed: String::new(),
            index: Value::Null,
            uploading: Default::default(),
            pictures: Pictures::new(),
            unpictured: HashMap::new(),
            sheets: HashMap::new(),
            player: play::Player::new(cx),
            grid: kept.grid,
            tiles: kept.tiles,
            low: kept.low,
            bars: Default::default(),
            enlarged: false,
            full: false,
            full_focus: cx.focus_handle(),
            from_tiles: false,
            found_again: None,
            over: [false; 2],
            selecting: false,
            tile_focus: cx.focus_handle().tab_stop(true).tab_index(0),
            tile_scroll: UniformListScrollHandle::new(),
            shelves: HashMap::new(),
            shelving: HashSet::new(),
            scrolls: HashMap::new(),
            marks: HashMap::new(),
            shown_way: HashMap::new(),
            columns_scroll: ScrollHandle::new(),
            to_end: false,
            clicked: String::new(),
            page_rows: 10,
            naming: None,
            peek: None,
            peek_count: 0,
            aimed: None,
            running: HashSet::new(),
            width: f32::from(window.viewport_size().width),
            height: f32::from(window.viewport_size().height),
            scale: 1.,
            zoom: kept.zoom,
            checked: HashMap::new(),
            batches: Vec::new(),
            gathering: Vec::new(),
            transfer_rows: ListState::new(0, gpui::ListAlignment::Top, px(300.)),
            transfer_order: Vec::new(),
            transfers_pointed: false,
            hovered: None,
            jobs_seen: String::new(),
            recovery: Value::Null,
            new_kit: None,
            limit: Value::Null,
            old: Default::default(),
            history: Value::Null,
            history_failed: String::new(),
            join_ends: 0,
            join_wait: 0,
            join_problem: String::new(),
            rejoin: false,
            shape: (kept.grid, kept.sort, kept.tiles),
            moved: 0,
            newest: Default::default(),
            host: first.host,
            #[cfg(test)]
            frames: 0,
            menu: None,
            dialogs: Dialogs::default(),
            dialog_shown: None,
            dialog_before: None,
            dialog_scroll: ScrollHandle::new(),
            chooser_scroll: ScrollHandle::new(),
            chooser_rows: ScrollHandle::new(),
            steps: Vec::new(),
            step_count: 0,
            toasts: Vec::new(),
            toast_held: false,
            toast_count: 0,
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

    /// Whether the action with this name is under way.
    fn runs(&self, name: &str) -> bool {
        self.running.contains(name)
    }

    /// The history cannot be shown as the present one before the owner
    /// decided about it.
    fn undecided(&self) -> bool {
        self.phase == Phase::Open && self.status["securityWarning"].is_string()
    }

    /// A newer version of the app changed the vault, which this one cannot
    /// read.
    fn outdated(&self) -> bool {
        self.phase == Phase::Open && self.status["updateNeeded"].is_string()
    }

    /// There is room for one column only.
    fn slim(&self) -> bool {
        self.width < 760.
    }

    /// What a page has of the window.
    fn page_width(&self) -> f32 {
        self.width - if self.view.is_settings() && !self.slim() { 236. } else { 0. }
    }

    /// Escape: closes the topmost thing, and nothing behind it.
    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            window.focus(&self.home(), cx);
        } else if self.dialogs.is_open() {
            let chose = matches!(self.dialogs.open().map(|o| &o.modal), Some(Modal::Move { .. }));
            self.dialogs.dismiss();
            if chose {
                self.back_to_link(None);
            }
        } else if self.naming.is_some() {
            self.drop_name(cx);
        } else if self.full {
            self.close_full(cx);
        } else if self.peek.take().is_some() {
        } else {
            if !self.fields.search.read(cx).text().is_empty() {
                self.fields.search.update(cx, |f, cx| f.set("", None, cx));
            } else {
                self.selecting = false;
                self.from_tiles = false;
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
        // The name is kept or dropped first.
        if self.menu.is_some() || self.naming.is_some() {
            return;
        }
        if back { window.focus_prev(cx) } else { window.focus_next(cx) }
        let full = self.full && !self.dialogs.is_open();
        let dialog = if full { self.full_focus.clone() } else { self.dialog_focus.clone() };
        if !full && !self.dialogs.is_open() || dialog.contains_focused(window, cx) {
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
        let turned = std::mem::take(&mut self.links.turned);
        if now != self.dialog_shown {
            if self.dialog_shown.is_none() {
                self.dialog_before = window.focused(cx);
            }
            self.dialog_shown = now;
            self.dialog_scroll = ScrollHandle::new();
            for f in self.fields.secrets() {
                f.update(cx, |f, cx| f.clear(cx));
            }
            let first = self.dialog_fields(cx).first().map(|(f, _)| f.read(cx).focus_handle_of());
            let to = match (self.dialogs.is_open(), first) {
                (true, Some(field)) => field,
                (true, None) => self.dialog_focus.clone(),
                (false, _) => self.dialog_before.take().filter(|f| f.is_rendered(window)).unwrap_or_else(|| self.home()),
            };
            window.focus(&to, cx);
        } else if let Some((field, _)) = self.dialog_fields(cx).first().filter(|_| turned) {
            let to = field.read(cx).focus_handle_of();
            window.focus(&to, cx);
        } else if now.is_none() && (refocus || window.focused(cx).is_none()) {
            window.focus(&if refocus { self.home() } else { self.root.clone() }, cx);
        }
    }

    /// What had the keyboard can go away with the page or the step of a
    /// dialog that held it. No key would do anything then, not even Tab.
    fn keep_keyboard(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(had) = window.focused(cx) else { return };
        let this = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            // Another control that got it meanwhile shows with the next frame.
            if had.is_rendered(window) || window.focused(cx).as_ref() != Some(&had) {
                return;
            }
            this.update(cx, |this, cx| {
                let to = if this.dialogs.is_open() { this.dialog_focus.clone() } else { this.home() };
                window.focus(&to, cx);
                cx.notify();
            }).ok();
        });
    }

    /// What has the focus when nothing else asks for it.
    fn home(&self) -> FocusHandle {
        if self.phase == Phase::Open && self.full { self.full_focus.clone() } else if self.phase == Phase::Open && self.view.lists() { self.list_focus.clone() } else { self.root.clone() }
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

    fn page(&self, t: Theme, title: &str, actions: Vec<El>, body: Vec<El>, _: &mut Context<Self>) -> El {
        div().flex_1().min_w(em(0.)).min_h(em(0.)).h_full().flex().flex_col().bg(t.panel)
            .child(self.page_bar(t, title, actions))
            .child(div().id("page").overflow_y_scroll().flex_1().p(em(12.)).child(div().max_w(em(860.)).flex().flex_col().gap(em(8.)).children(body)))
            .into_any_element()
    }

    fn page_bar(&self, t: Theme, title: &str, actions: Vec<El>) -> El {
        // Large text leaves no room beside the title: the buttons go below it.
        bar(t).h_auto().min_h(em(parts::BAR)).py(em(8.)).px(em(12.)).flex_wrap().child(div().flex_none().whitespace_nowrap().child(heading(title, 13.)))
            .child(div().ml_auto().flex().flex_wrap().items_center().justify_end().gap(em(8.)).children(actions)).into_any_element()
    }

    fn field(&self, t: Theme, label: &str, f: &Entity<TextInput>) -> El {
        div().flex().flex_col().gap(em(4.)).child(div().text_color(t.text).child(label.to_string())).child(f.clone()).into_any_element()
    }

    /// A computer that waits for its approval shows on every page of an
    /// owner, and leads to the page that answers it.
    fn asks_banner(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        if self.pairings.is_empty() || !self.owner() || self.view == View::Devices {
            return None;
        }
        let words = match self.pairings.iter().filter(|p| p["outdated"] != true).count() {
            0 => "A device that wants to join needs an update first.",
            1 => "A device asks for your approval.",
            _ => "Several devices ask for your approval.",
        };
        Some(banner_line(t, "asks", Some(t.pending), words)
            .child(button(t, "see-devices", "Look at it", Kind::Plain, true, cx.listener(|this, _, _, cx| this.go(View::Devices, cx)))).into_any_element())
    }

    fn banner(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let failing = self.access.iter().find(|a| a["lastCheck"]["passed"] == false);
        let ended = self.status["sessionRefused"] == true || (!self.online && self.status["account"]["signedIn"] != true);
        let service = text(&self.status, "service").to_string();
        if self.link.hangs() {
            let starting = self.starting.is_some();
            let words = "The drive on this computer does not answer. This is what it said last.";
            return Some(banner_line(t, "banner", Some(t.failure), words)
                .child(button(t, "restart-daemon", if starting { "Restarting…" } else { "Restart" }, Kind::Plain, !starting, cx.listener(|this, _, _, cx| this.start_daemon(true, cx)))).into_any_element());
        }
        if self.status["denied"] == true {
            let words = "The service refuses this computer: another device may have removed it. To use it again, set this vault aside and join anew.";
            return Some(banner_line(t, "banner", Some(t.failure), words)
                .child(button(t, "denied", "Set it aside…", Kind::Plain, true, cx.listener(|this, _, _, cx| {
                    this.dialogs.show(Modal::Leave { to: None });
                    cx.notify();
                }))).into_any_element());
        }
        if self.link.is_silent() {
            let words = "Connecting again to the background service of this computer.";
            return Some(banner_line(t, "banner", None, words).into_any_element());
        }
        let (color, words) = if !self.lock_failed.is_empty() {
            (t.failure, format!("This computer is not locked: {}", self.lock_failed))
        } else if ended {
            (t.pending, "The account session ended. Transfers wait until you sign in; the vault stays unlocked.".to_string())
        } else if !self.online {
            (t.pending, "The service is unreachable. Transfers wait and go on by themselves.".to_string())
        } else {
            let a = failing?;
            (t.failure, format!("The check of {} failed. See Storage and copies.", text(a, "source")))
        };
        Some(banner_line(t, "banner", Some(color), words)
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
        let t = Theme::now();
        let open = self.phase == Phase::Open && !self.undecided() && !self.outdated();
        self.scale = saved::scale(cx.text_scale_factor(), self.zoom);
        window.set_rem_size(px(ui::BASE * self.scale));
        self.width = f32::from(window.viewport_size().width) / self.scale;
        self.height = f32::from(window.viewport_size().height) / self.scale;
        #[cfg(test)]
        {
            self.frames += 1;
        }
        if !self.slim() {
            self.selecting = false;
        }
        let shape = (self.grid, self.list.sort, self.tiles);
        if self.shape != shape {
            self.shape = shape;
            self.keep_later(window, cx);
        }
        self.drop_pictures(window, cx);
        self.refocus |= self.bar_leaves(window, cx);
        self.settle_focus(window, cx);
        self.keep_keyboard(window, cx);
        self.pictures.frame();
        self.fit_screen(window);
        let viewer = if open { self.viewer(t, window, cx) } else { None };
        // Nothing behind a preview over the whole window is drawn.
        let body: El = if viewer.is_some() {
            div().into_any_element()
        } else if open {
            let banners: Vec<El> = [self.banner(t, cx), self.asks_banner(t, cx)].into_iter().flatten().chain(self.moves_bar(t, cx)).chain(self.gather_bar(t, cx)).chain(self.import_bar(t, cx)).chain(self.verifying_bar(t, cx)).collect();
            let page: El = match self.view {
                View::Files | View::Recent | View::Trash | View::Shared => self.browser(t, window, cx),
                View::Transfers => self.transfers(t, cx),
                View::Devices => { let p = self.devices_page(t, cx); self.beside(t, p, cx) }
                View::People => { let p = self.people_page(t, cx); self.beside(t, p, cx) }
                View::Storage => { let p = self.storage_page(t, cx); self.beside(t, p, cx) }
                View::Help => { let p = self.help_page(t, cx); self.beside(t, p, cx) }
                View::Settings => {
                    let p = if self.old.open {
                        let body = self.old_body(t, cx);
                        self.page(t, "Files from a recovery kit", vec![], body, cx)
                    } else {
                        self.settings_page(t, cx)
                    };
                    self.beside(t, p, cx)
                }
            };
            let (bars, scale, this) = (self.bars.clone(), self.scale, cx.weak_entity());
            div().size_full().flex().flex_col()
                .child(self.top_bar(t, window, cx))
                .child(div().relative().flex_none().children(banners).child(
                    // The halves share what the banners leave.
                    gpui::canvas(move |b, _, cx| {
                        let high = f32::from(b.size.height) / scale;
                        if (bars.replace(high) - high).abs() > 0.5 {
                            cx.defer(move |cx| { this.update(cx, |_, cx| cx.notify()).ok(); });
                        }
                    }, |_, _, _, _| {}).absolute().size_full()))
                .child(div().flex_1().min_h(em(0.)).flex().flex_col().child(page))
                .children(self.transfer_line(t, cx))
                .child(self.foot_bar(t, window, cx))
                .into_any_element()
        } else if self.outdated() {
            self.update_page(t, cx)
        } else if self.undecided() {
            self.decision(t, cx)
        } else {
            self.gate(t, cx)
        };
        let whole = div();
        #[cfg(debug_assertions)]
        let whole = whole.on_action(cx.listener(|_, _: &CountMe, _, cx| {
            map::count();
            cx.notify();
        }));
        self.follows_divider(whole.id("window"), cx)
            .track_focus(&self.root)
            .role(Role::Application)
            .aria_label("Drive")
            .relative()
            .size_full()
            .bg(t.panel)
            .text_color(t.text)
            .font_family("Inter")
            .text_size(em(13.))
            .line_height(em(18.))
            .on_action(cx.listener(|this, _: &NextField, window, cx| this.tab(false, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousField, window, cx| this.tab(true, window, cx)))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                if this.phase == Phase::Open && !this.covered() {
                    let f = this.fields.search.read(cx).focus_handle_of();
                    window.focus(&f, cx);
                }
            }))
            .on_action(cx.listener(Self::cancel))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                // Enter with no control in hand is for the suggested one.
                if e.keystroke.key == "enter" && !e.keystroke.modifiers.modified() && this.root.is_focused(window)
                    && let Some(step) = this.suggested()
                {
                    this.begin(step, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Back, window, cx| this.travel(true, window, cx)))
            .on_action(cx.listener(|this, _: &Close, window, cx| {
                this.close(window, cx);
            }))
            .on_action(cx.listener(|this, _: &LockNow, window, cx| if this.phase == Phase::Open { this.ask_lock(window, cx) }))
            .on_action(cx.listener(|this, _: &ReadAgain, _, cx| this.read_again(cx)))
            .on_action(cx.listener(|this, _: &Larger, window, cx| this.resize(Some(true), window, cx)))
            .on_action(cx.listener(|this, _: &Smaller, window, cx| this.resize(Some(false), window, cx)))
            .on_action(cx.listener(|this, _: &FirstSize, window, cx| this.resize(None, window, cx)))
            .on_action(cx.listener(|this, _: &NewFolder, window, cx| if this.may_add_now(cx) { this.name_new(window, cx) }))
            .on_action(cx.listener(|this, _: &UploadFiles, _, cx| if this.may_add_now(cx) { this.upload_dialog(false, cx) }))
            .on_action(cx.listener(|this, _: &ShowKeys, _, cx| if !this.covered() {
                this.dialogs.show(Modal::Keys);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Forward, window, cx| this.travel(false, window, cx)))
            .on_mouse_down(gpui::MouseButton::Navigate(gpui::NavigationDirection::Back), cx.listener(|this, _, window, cx| this.travel(true, window, cx)))
            .on_mouse_down(gpui::MouseButton::Navigate(gpui::NavigationDirection::Forward), cx.listener(|this, _, window, cx| this.travel(false, window, cx)))
            .child(body)
            .children(viewer)
            .children(self.peek_view(t, cx))
            .children(self.dialog(t, window, cx))
            .children(self.menu_view(t, window, cx))
            .children(self.toasts_view(t, cx))
            .children(map::end())
    }
}
