//! The surfaces of the window and what they ask of the daemon.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use drive_archive::kit::{Kit, KitFile};
use drive_daemon::{ipc, paths::Paths};
use gpui::{
    AnyElement, App, Context, Entity, ExternalPaths, FocusHandle, FontWeight, Image, ImageFormat,
    KeyBinding, KeyDownEvent, PathPromptOptions, Role, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window, actions, div, img, prelude::*, px, uniform_list,
};
use serde_json::{Value, json};

use crate::input::{FieldEvent, TextInput};
use crate::theme::Theme;
use crate::ui::{self, Flag, Kind, Mark, button, icon, icon_button, text};

mod browse;
use browse::{By, Edit, Menu, TILE};

actions!(drive, [NextField, PreviousField, Search, Cancel]);

pub fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NextField, None),
        KeyBinding::new("shift-tab", PreviousField, None),
        KeyBinding::new("ctrl-f", Search, None),
        KeyBinding::new("escape", Cancel, None),
    ]);
}

type Reply = Result<Value, String>;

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

/// An incoming file whose name is taken.
#[derive(Clone)]
struct Clash {
    path: PathBuf,
    dest: String,
    existing: String,
    same: bool,
    folder: bool,
}

enum Modal {
    NewFolder,
    Rename { id: String, name: String },
    Move { ids: Vec<String>, folders: Vec<Value> },
    Versions { id: String, name: String, list: Vec<Value> },
    Clashes { list: Vec<Clash>, all: bool },
    Purge { id: String, name: String },
    Approve { request: String, asks: String },
    Revoke { device: String, label: String },
    AddAccess,
    /// Another server, or a vault that was set aside.
    Leave { to: Option<Value> },
    Note { title: String, lines: Vec<String> },
    /// The new vault still needs its saved kit opened again.
    Prove { kit: PathBuf },
    /// A kit with a passphrase, for the request that needs it.
    KitPass { request: Value, done: Done },
    /// A restore from the trash that needs a choice: its folder is gone, or
    /// its name is taken there.
    Restore { params: Value, name: String, gone: bool, why: String },
}

/// What follows a request about a kit that went well.
#[derive(Clone)]
enum Done {
    Say(String),
    /// The kit of a new vault, now proved.
    Proved(PathBuf),
}

/// Below this width the preview lies over the list.
const NARROW: f32 = 1000.;
const PANEL: f32 = 360.;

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
    endpoint: Entity<TextInput>,
    send: Entity<TextInput>,
    receive: Entity<TextInput>,
    kit: Entity<TextInput>,
}

pub struct Drive {
    paths: Arc<Paths>,
    phase: Phase,
    setup: Setup,
    status: Value,
    vault: Value,
    view: View,
    folder: String,
    listing: Value,
    /// The rows as they show; see `arrange`.
    entries: Vec<Value>,
    edits: Vec<Edit>,
    edit_count: usize,
    sort: (By, bool),
    grid: bool,
    menu: Option<Menu>,
    menu_focus: FocusHandle,
    /// The daemon starts again with another vault.
    moving: Option<std::time::Instant>,
    found: Option<Value>,
    /// The text that `found` answers.
    found_for: String,
    facts: HashMap<String, Value>,
    asked: HashSet<String>,
    selected: HashSet<String>,
    cursor: usize,
    anchor: usize,
    panel: bool,
    pictures: HashMap<String, Option<Arc<Image>>>,
    jobs: Vec<Value>,
    trash: Vec<Value>,
    /// The folders of the vault, and which of them are unfolded.
    folders: Vec<Value>,
    unfolded: HashSet<String>,
    /// Until the open surface was read: that it is being read, or why it
    /// could not be. It never says that something is empty before that.
    unread: Option<String>,
    devices: Vec<Value>,
    pairings: Vec<Value>,
    coverage: Value,
    access: Vec<Value>,
    plans: Value,
    modal: Option<Modal>,
    busy: bool,
    error: String,
    toast: String,
    /// What takes back the change that the message names.
    undo: Option<Value>,
    toast_count: usize,
    online: bool,
    head: u64,
    /// The list takes the focus back when a dialog closed.
    refocus: bool,
    list: FocusHandle,
    /// The window itself: it has the focus while nothing inside has it, so
    /// that the keyboard works from the first moment.
    root: FocusHandle,
    /// Setting up lets the keyring of the session unlock this computer.
    keyring: bool,
    scroll: UniformListScrollHandle,
    fields: Fields,
}

fn key(e: &Value) -> String {
    format!("{}/{}", text(e, "id"), text(e, "version"))
}

/// A limit as the fields show it.
fn megabytes(n: u64) -> String {
    let t = format!("{:.3}", n as f64 / 1e6);
    t.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn is_folder(e: &Value) -> bool {
    e["kind"] == "folder"
}

impl Drive {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            source: field("Folder or bucket", "/mnt/copy or s3://bucket/prefix", false, cx),
            endpoint: field("Storage endpoint", "https://fsn1.your-objectstorage.com", false, cx),
            send: field("Most to send, in MB per second", "No limit", false, cx),
            receive: field("Most to receive, in MB per second", "No limit", false, cx),
            kit: field("Passphrase of the kit", "", true, cx),
        };
        for (f, submit) in [
            (&fields.unlock, Self::unlock as fn(&mut Self, &mut Window, &mut Context<Self>)),
            (&fields.name, Self::confirm_name),
            (&fields.kit, |this, _, cx| this.confirm_kit(cx)),
            (&fields.again, |this, _, cx| {
                if !this.busy {
                    this.enroll(this.setup == Setup::Create, cx);
                }
            }),
            (&fields.service, |this, _, cx| {
                let service = this.fields.service.read(cx).text().trim().to_string();
                this.sign_in(service, cx);
            }),
            (&fields.vault, |this, _, cx| {
                if this.phase == Phase::Open {
                    this.name_vault(cx)
                }
            }),
            (&fields.send, |this, _, cx| this.set_limits(cx)),
            (&fields.receive, |this, _, cx| this.set_limits(cx)),
            (&fields.search, |this, window, cx| window.focus(&this.list.clone(), cx)),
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
                if !this.fields.search.read(cx).text().trim().is_empty() {
                    this.view = View::Files;
                }
                this.run_search(cx);
            }
        })
        .detach();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
        let paths = Paths::from_env().unwrap_or(Paths { state: PathBuf::new(), runtime: PathBuf::new() });
        let kept = std::fs::read(paths.state.join("window.json")).ok();
        let grid = kept.and_then(|b| serde_json::from_slice::<Value>(&b).ok()).is_some_and(|v| v["grid"] == true);
        let mut this = Self {
            paths: Arc::new(paths),
            phase: Phase::Asking,
            setup: Setup::Choose,
            status: Value::Null,
            vault: Value::Null,
            view: View::Files,
            folder: String::new(),
            listing: Value::Null,
            entries: Vec::new(),
            edits: Vec::new(),
            edit_count: 0,
            sort: (By::Name, false),
            grid,
            menu: None,
            menu_focus: cx.focus_handle(),
            moving: None,
            found: None,
            found_for: String::new(),
            facts: HashMap::new(),
            asked: HashSet::new(),
            selected: HashSet::new(),
            cursor: 0,
            anchor: 0,
            panel: false,
            pictures: HashMap::new(),
            jobs: Vec::new(),
            trash: Vec::new(),
            folders: Vec::new(),
            unfolded: HashSet::new(),
            unread: None,
            devices: Vec::new(),
            pairings: Vec::new(),
            coverage: Value::Null,
            access: Vec::new(),
            plans: Value::Null,
            modal: None,
            busy: false,
            error: String::new(),
            toast: String::new(),
            undo: None,
            toast_count: 0,
            online: false,
            head: 0,
            refocus: false,
            list: cx.focus_handle().tab_stop(true),
            root: cx.focus_handle(),
            keyring: true,
            scroll: UniformListScrollHandle::new(),
            fields,
        };
        this.watch(window, cx);
        this
    }

    // -- the daemon --------------------------------------------------------------

    /// One request beside the interface; `then` gets the answer.
    fn ask(
        &self,
        request: Value,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static,
    ) {
        let paths = self.paths.clone();
        cx.spawn(async move |this, cx| {
            let reply = cx
                .background_executor()
                .spawn(async move { ipc::call(&paths, request) })
                .await;
            this.update(cx, |this, cx| {
                then(this, reply, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn view_of(&self, name: &str, params: Value, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, Reply, &mut Context<Self>) + 'static) {
        self.ask(json!({"op": "view", "view": name, "params": params}), cx, then);
    }

    /// Asks for the state and the jobs again and again, and for the history
    /// twice a minute, since other devices may change the vault.
    fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let mut turn = 0u32;
            loop {
                let Ok(paths) = this.update(cx, |t, _| t.paths.clone()) else { return };
                let (status, jobs) = cx
                    .background_executor()
                    .spawn(async move {
                        (ipc::call(&paths, json!({"op": "status"})), ipc::call(&paths, json!({"op": "jobs"})))
                    })
                    .await;
                let alive = this.update_in(cx, |this, window, cx| {
                    this.absorb(status, jobs, window, cx);
                    if this.phase == Phase::Open && turn % 30 == 29 {
                        this.ask(json!({"op": "refresh"}), cx, |_, _, _| {});
                    }
                });
                if alive.is_err() {
                    return;
                }
                turn = turn.wrapping_add(1);
                cx.background_executor().timer(Duration::from_millis(1000)).await;
            }
        })
        .detach();
    }

    fn absorb(&mut self, status: Reply, jobs: Reply, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.phase.clone();
        match status {
            Err(_) if self.moving.is_some_and(|at| at.elapsed() < Duration::from_secs(15)) => self.phase = Phase::Asking,
            Err(e) => self.phase = Phase::NoDaemon(e),
            Ok(s) => {
                self.moving = None;
                self.phase = if s["vault"].is_null() {
                    Phase::NoVault
                } else if s["locked"] == true {
                    Phase::Locked
                } else {
                    Phase::Open
                };
                self.online = s["online"] == true;
                let head = s["head"].as_u64().unwrap_or(self.head);
                let moved = head != self.head;
                self.head = head;
                self.status = s;
                // A window that opens while this computer joins goes on.
                let code = text(&self.status, "pairingCode").to_string();
                if self.phase == Phase::NoVault && !code.is_empty() && was == Phase::Asking {
                    self.setup = Setup::Waiting { code };
                    self.poll_pairing(cx);
                }
                if self.phase == Phase::Open && (moved || was != Phase::Open) {
                    self.load(cx);
                }
            }
        }
        if let Ok(j) = jobs {
            self.jobs = j["jobs"].as_array().cloned().unwrap_or_default();
            self.jobs.reverse();
        }
        if self.phase != was {
            match self.phase {
                Phase::Locked => {
                    self.forget();
                    let f = self.fields.unlock.read(cx).focus_handle_of();
                    window.focus(&f, cx);
                }
                Phase::Open => window.focus(&self.list.clone(), cx),
                _ => {
                    self.forget();
                    window.focus(&self.root.clone(), cx);
                }
            }
        }
        cx.notify();
    }

    /// Drops everything decrypted from the window.
    fn forget(&mut self) {
        self.vault = Value::Null;
        self.listing = Value::Null;
        self.entries.clear();
        self.edits.clear();
        self.menu = None;
        self.undo = None;
        self.toast.clear();
        self.found = None;
        self.facts.clear();
        self.asked.clear();
        self.selected.clear();
        self.pictures.clear();
        self.trash.clear();
        self.folders.clear();
        self.unfolded.clear();
        self.coverage = Value::Null;
        self.plans = Value::Null;
        self.devices.clear();
        self.modal = None;
        self.panel = false;
        self.folder.clear();
        self.head = 0;
        self.view = View::Files;
    }

    /// Reads the state that the open surface shows.
    fn load(&mut self, cx: &mut Context<Self>) {
        self.view_of("vault", json!({}), cx, |this, r, _| {
            if let Ok(v) = r {
                this.vault = v;
            }
        });
        self.load_folder(cx);
        self.view_of("folders", json!({}), cx, |this, r, _| {
            if let Some(f) = r.ok().and_then(|v| v["folders"].as_array().cloned()) {
                this.folders = f;
            }
        });
        self.ask(json!({"op": "coverage"}), cx, |this, r, _| {
            if let Ok(v) = r {
                this.coverage = v;
            }
        });
        self.ask(json!({"op": "access-list"}), cx, |this, r, _| {
            if let Ok(v) = r {
                this.access = v["paths"].as_array().cloned().unwrap_or_default();
            }
        });
        self.load_page(cx);
    }

    /// Notes that the surface `view` was read, or why it was not.
    fn was_read(&mut self, view: View, r: &Reply) {
        if self.view == view {
            self.unread = r.as_ref().err().map(|e| ui::sentence(e));
        }
    }

    fn load_page(&mut self, cx: &mut Context<Self>) {
        match self.view {
            View::Trash => self.view_of("trashList", json!({}), cx, |this, r, _| {
                this.was_read(View::Trash, &r);
                this.trash = r.ok().and_then(|v| v["items"].as_array().cloned()).unwrap_or_default();
            }),
            View::Devices => {
                self.ask(json!({"op": "devices"}), cx, |this, r, _| {
                    this.was_read(View::Devices, &r);
                    this.devices = r.ok().and_then(|v| v["devices"].as_array().cloned()).unwrap_or_default();
                });
                self.ask(json!({"op": "pairings"}), cx, |this, r, _| {
                    this.pairings = r.ok().and_then(|v| v["pairings"].as_array().cloned()).unwrap_or_default();
                });
            }
            View::Storage => self.ask(json!({"op": "gc-list"}), cx, |this, r, _| {
                this.was_read(View::Storage, &r);
                this.plans = r.unwrap_or(Value::Null);
            }),
            _ => {}
        }
    }

    fn load_folder(&mut self, cx: &mut Context<Self>) {
        let id = self.folder.clone();
        let saved = self.saved_edits();
        self.view_of("folder", json!({"id": id}), cx, move |this, r, cx| {
            this.drop_edits(&saved);
            if this.folder != id {
                return;
            }
            match r {
                Ok(v) => {
                    this.folder = text(&v, "id").to_string();
                    this.listing = v;
                    // An open dialog keeps its own error.
                    if this.modal.is_none() {
                        this.error.clear();
                    }
                }
                Err(e) if this.online => this.error = e,
                Err(_) => {}
            }
            this.arrange();
            this.want_all(cx);
            // Matches are of the vault as it was; look again.
            if this.found.is_some() {
                this.run_search(cx);
            }
        });
    }

    fn open_folder(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.view = View::Files;
        self.folder = id.to_string();
        self.selected.clear();
        self.cursor = 0;
        self.anchor = 0;
        self.found = None;
        self.arrange();
        self.fields.search.update(cx, |f, cx| {
            if !f.text().is_empty() {
                f.set("", None, cx)
            }
        });
        self.load_folder(cx);
        window.focus(&self.list.clone(), cx);
        cx.notify();
    }

    fn go(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        self.unread = matches!(view, View::Trash | View::Devices | View::Storage).then(|| "Reading…".to_string());
        if view == View::Settings {
            let name = text(&self.vault, "name").to_string();
            self.fields.vault.update(cx, |f, cx| f.set(&name, None, cx));
        }
        if matches!(view, View::Transfers | View::Settings) {
            for (f, name) in [(&self.fields.send, "upload"), (&self.fields.receive, "download")] {
                let shown = self.status["limits"][name].as_u64().map_or(String::new(), megabytes);
                f.update(cx, |f, cx| f.set(&shown, None, cx));
            }
        }
        self.load_page(cx);
        cx.notify();
    }

    fn say(&mut self, what: impl Into<String>, cx: &mut Context<Self>) {
        self.say_undo(what.into(), None, cx)
    }

    fn say_undo(&mut self, what: String, undo: Option<Value>, cx: &mut Context<Self>) {
        self.toast = what;
        self.undo = undo;
        self.toast_count += 1;
        let mine = self.toast_count;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(6)).await;
            this.update(cx, |this, cx| {
                if this.toast_count == mine {
                    this.toast.clear();
                    this.undo = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// One change; a failure is said and a success reads the state again.
    fn change(&mut self, request: Value, done: impl Into<String>, cx: &mut Context<Self>) {
        let done = done.into();
        self.busy = true;
        self.ask(request, cx, move |this, r, cx| {
            this.busy = false;
            match r {
                Ok(_) => {
                    this.refocus = this.modal.take().is_some();
                    this.selected.clear();
                    this.load(cx);
                    if !done.is_empty() {
                        this.say(done, cx);
                    }
                }
                Err(e) => {
                    if this.modal.is_some() {
                        this.error = ui::sentence(&e);
                    } else {
                        this.say(ui::sentence(&e), cx);
                    }
                }
            }
        });
        cx.notify();
    }

    fn view_change(view: &str, params: Value) -> Value {
        json!({"op": "view", "view": view, "params": params})
    }

    // -- unlock and first launch ---------------------------------------------------

    fn unlock(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let pass = self.fields.unlock.read(cx).text();
        if pass.is_empty() || self.busy {
            return;
        }
        self.busy = true;
        self.error.clear();
        self.ask(json!({"op": "unlock", "passphrase": pass}), cx, |this, r, cx| {
            this.busy = false;
            match r {
                Ok(_) => this.fields.unlock.update(cx, |f, cx| f.set("", None, cx)),
                Err(e) => this.error = ui::sentence(&e),
            }
        });
        cx.notify();
    }

    fn signed_in(&self, service: &str) -> bool {
        let a = &self.status["account"];
        a["signedIn"] == true && text(a, "service") == service.trim_end_matches('/')
    }

    /// Signs in through the system browser; the daemon takes the answer.
    fn sign_in(&mut self, service: String, cx: &mut Context<Self>) {
        if service.is_empty() {
            self.error = "Enter the address of the service.".into();
            return cx.notify();
        }
        self.error.clear();
        self.ask(json!({"op": "sign-in", "service": service}), cx, |this, r, cx| match r {
            Ok(v) => {
                this.say("Sign in with the browser window that opened.", cx);
                cx.open_url(text(&v, "url"));
            }
            Err(e) if this.phase == Phase::Open => this.say(ui::sentence(&e), cx),
            Err(e) => this.error = ui::sentence(&e),
        });
        cx.notify();
    }

    fn start_daemon(&mut self, cx: &mut Context<Self>) {
        // The daemon belongs to the user session, not to this window.
        let bin = std::env::current_exe()
            .ok()
            .and_then(|p| Some(p.parent()?.join("drive")))
            .filter(|p| p.exists())
            .unwrap_or_else(|| "drive".into());
        let r = std::process::Command::new(bin)
            .arg("daemon")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        if let Err(e) = r {
            self.error = format!("The daemon did not start: {e}. Is the drive command installed?");
        }
        cx.notify();
    }

    /// Starts creating or joining with what is known already filled in.
    fn begin(&mut self, step: Setup, window: &mut Window, cx: &mut Context<Self>) {
        self.setup = step;
        self.error.clear();
        let service = text(&self.status["account"], "service").to_string();
        let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        for (f, value) in [(&self.fields.service, service.as_str()), (&self.fields.device, name.trim()), (&self.fields.vault, "My files")] {
            f.update(cx, |f, cx| {
                if f.text().is_empty() && !value.is_empty() {
                    f.set(value, None, cx)
                }
            });
        }
        let f = self.fields.service.read(cx).focus_handle_of();
        window.focus(&f, cx);
        cx.notify();
    }

    /// Sets the limits that the two fields show; an empty one is none.
    fn set_limits(&mut self, cx: &mut Context<Self>) {
        let mut request = json!({"op": "limits"});
        for (f, name) in [(self.fields.send.clone(), "upload"), (self.fields.receive.clone(), "download")] {
            let t = f.read(cx).text().trim().replace(',', ".");
            request[name] = match t.parse::<f64>() {
                _ if t.is_empty() => Value::Null,
                Ok(n) if n.is_finite() && n > 0. => json!((n * 1e6) as u64),
                _ => return self.say(format!("{t} is not a number of megabytes per second."), cx),
            };
        }
        self.ask(request, cx, |this, r, cx| match r {
            Ok(_) => this.say("The limits are set.", cx),
            Err(e) => this.say(ui::sentence(&e), cx),
        });
    }

    fn enroll(&mut self, create: bool, cx: &mut Context<Self>) {
        let get = |f: &Entity<TextInput>| f.read(cx).text().trim().to_string();
        let (service, label) = (get(&self.fields.service), get(&self.fields.device));
        let pass = self.fields.pass.read(cx).text();
        self.error = if service.is_empty() || label.is_empty() {
            "Fill in every field.".into()
        } else if !self.signed_in(&service) {
            "Sign in to the service first.".into()
        } else if pass.chars().count() < 10 {
            "Use an unlock passphrase of at least 10 characters.".into()
        } else if pass != self.fields.again.read(cx).text() {
            "The two passphrases differ.".into()
        } else {
            String::new()
        };
        if !self.error.is_empty() {
            return cx.notify();
        }
        let base = json!({"service": service, "label": label, "passphrase": pass,
            "keyring": self.keyring && self.has_keyring()});
        if !create {
            self.busy = true;
            let mut request = base;
            request["op"] = json!("pair");
            request["capabilities"] = json!(1 | 2 | 8);
            self.ask(request, cx, |this, r, cx| {
                this.busy = false;
                match r {
                    Ok(v) => {
                        this.setup = Setup::Waiting { code: text(&v, "fingerprint").into() };
                        this.poll_pairing(cx);
                    }
                    Err(e) => this.error = ui::sentence(&e),
                }
            });
            return cx.notify();
        }
        let mut base = base;
        base["name"] = json!(self.fields.vault.read(cx).text().trim());
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        let chosen = cx.prompt_for_new_path(Path::new(&home), Some("drive-recovery-kit.txt"));
        cx.spawn(async move |this, cx| {
            let kit = match chosen.await {
                Ok(Ok(Some(p))) => p,
                Ok(Err(e)) => {
                    this.update(cx, |this, cx| {
                        this.error = format!("The file dialog did not open: {e}");
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                _ => return,
            };
            this.update(cx, |this, cx| {
                this.busy = true;
                let mut request = base;
                request["op"] = json!("create-vault");
                request["kitOut"] = json!(kit);
                this.ask(request, cx, move |this, r, cx| match r {
                    Ok(_) => {
                        this.busy = false;
                        this.setup = Setup::Choose;
                        this.refocus = true;
                        for f in [&this.fields.pass, &this.fields.again] {
                            f.update(cx, |f, cx| f.set("", None, cx));
                        }
                        this.modal = Some(Modal::Prove { kit: kit.clone() });
                        this.load(cx);
                        this.prove_kit(kit, cx);
                    }
                    Err(e) => {
                        this.busy = false;
                        this.error = ui::sentence(&e);
                    }
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn has_keyring(&self) -> bool {
        matches!(text(&self.status["keyring"], "state"), "open" | "locked")
    }

    /// The owner opens the new kit again from where it was saved. It must
    /// restore a probe from storage by itself.
    fn prove_kit(&mut self, kit: PathBuf, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open the kit you saved".into()),
        });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(p))) => this.with_kit(json!({"op": "test-kit", "path": p[0]}), Done::Proved(kit), cx),
                Ok(Err(e)) => this.say(format!("The file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Sends a request about a kit file. A kit with a passphrase asks for
    /// it first.
    fn with_kit(&mut self, request: Value, done: Done, cx: &mut Context<Self>) {
        let protected = std::fs::read_to_string(text(&request, "path"))
            .is_ok_and(|t| matches!(Kit::parse(&t), Ok(KitFile::Protected(_))));
        self.error.clear();
        if protected {
            self.fields.kit.update(cx, |f, cx| f.set("", None, cx));
            self.modal = Some(Modal::KitPass { request, done });
            return cx.notify();
        }
        self.send_kit(request, done, cx);
    }

    fn confirm_kit(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::KitPass { request, done }) = &self.modal else { return };
        let pass = self.fields.kit.read(cx).text();
        if pass.is_empty() || self.busy {
            return;
        }
        let (mut request, done) = (request.clone(), done.clone());
        request["passphrase"] = json!(pass);
        self.error.clear();
        self.send_kit(request, done, cx);
    }

    fn send_kit(&mut self, request: Value, done: Done, cx: &mut Context<Self>) {
        let kit = match done {
            Done::Say(words) => return self.change(request, words, cx),
            Done::Proved(kit) => kit,
        };
        self.busy = true;
        self.ask(request, cx, move |this, r, cx| {
            this.busy = false;
            match r {
                Ok(_) => {
                    this.modal = Some(Modal::Note {
                        title: "The vault is ready".into(),
                        lines: vec![
                            format!("The recovery kit is at {}.", kit.display()),
                            "The kit was opened again and restored a test file from storage by itself.".into(),
                            "Keep it apart from this computer, with a second copy elsewhere. Without the kit and without an enrolled device nobody can restore the files, not the operator and not support.".into(),
                        ],
                    });
                    this.load(cx);
                }
                Err(e) => {
                    if !matches!(this.modal, Some(Modal::KitPass { .. })) {
                        this.modal = Some(Modal::Prove { kit });
                    }
                    this.error = ui::sentence(&e);
                }
            }
        });
        cx.notify();
    }

    fn poll_pairing(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let Ok(paths) = this.update(cx, |t, _| t.paths.clone()) else { return };
                let r = cx
                    .background_executor()
                    .spawn(async move { ipc::call(&paths, json!({"op": "pair-status"})) })
                    .await;
                let go_on = this.update(cx, |this, cx| {
                    let state = r.as_ref().map(|v| text(v, "state").to_string());
                    match state.as_deref() {
                        Ok("pending") => return matches!(this.setup, Setup::Waiting { .. }),
                        Ok("paired") => {}
                        Ok("rejected") => this.error = "The owner device rejected this device.".into(),
                        Ok(_) => this.error = "The request expired.".into(),
                        Err(e) => this.error = ui::sentence(e),
                    }
                    { this.setup = Setup::Choose; this.refocus = true; }
                    cx.notify();
                    false
                });
                if !go_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    // -- files ------------------------------------------------------------------------

    fn rows(&self) -> &[Value] {
        &self.entries
    }

    fn picked(&self) -> Vec<Value> {
        self.rows().iter().filter(|e| self.selected.contains(text(e, "id"))).cloned().collect()
    }

    /// The vault path of an entry, for the operations of the daemon.
    fn path_of(&self, e: &Value) -> String {
        if let Some(p) = e["path"].as_str() {
            return p.to_string();
        }
        let base = self.folder_path();
        let name = text(e, "name");
        if base == "/" { format!("/{name}") } else { format!("{base}/{name}") }
    }

    fn folder_path(&self) -> String {
        let parts: Vec<&str> = self.listing["path"]
            .as_array()
            .map(|a| a.iter().map(|c| text(c, "name")).collect())
            .unwrap_or_default();
        format!("/{}", parts.join("/"))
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

    fn run_search(&mut self, cx: &mut Context<Self>) {
        let q = self.fields.search.read(cx).text();
        if q.trim().is_empty() {
            self.found = None;
            self.arrange();
            return cx.notify();
        }
        if self.found.is_none() {
            self.cursor = 0;
            self.selected.clear();
        }
        self.view_of("search", json!({"query": q}), cx, move |this, r, cx| {
            // An answer to older text does not replace a newer one.
            if this.fields.search.read(cx).text() == q {
                this.found_for = q;
                this.found = r.ok();
                this.arrange();
            }
        });
    }

    /// Sizes, times and pictures of the rows in view.
    fn want(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let n = self.rows().len();
        let rows = self.rows()[range.start.min(n)..range.end.min(n)].to_vec();
        for e in rows.iter().filter(|e| !e["media"].is_null()) {
            self.want_picture(e, "thumbnail", cx);
        }
        self.want_facts(rows, cx);
    }

    fn want_facts(&mut self, mut rows: Vec<Value>, cx: &mut Context<Self>) {
        rows.retain(|e| !is_folder(e) && !self.asked.contains(&key(e)));
        if rows.is_empty() {
            return;
        }
        for e in &rows {
            self.asked.insert(key(e));
        }
        let ids: Vec<&str> = rows.iter().map(|e| text(e, "id")).collect();
        self.view_of("facts", json!({"ids": ids}), cx, {
            let rows = rows.clone();
            move |this, r, _| {
                let Ok(v) = r else {
                    for e in &rows {
                        this.asked.remove(&key(e));
                    }
                    return;
                };
                for e in &rows {
                    this.facts.insert(key(e), v[text(e, "id")].clone());
                }
                if this.sort.0 != By::Name {
                    this.arrange();
                }
            }
        });
    }

    fn want_picture(&mut self, e: &Value, role: &'static str, cx: &mut Context<Self>) {
        let id = format!("{}/{role}", key(e));
        if self.pictures.contains_key(&id) {
            return;
        }
        self.pictures.insert(id.clone(), None);
        let request = json!({"op": "preview-data", "path": self.path_of(e), "role": role});
        self.ask(request, cx, move |this, r, _| {
            let picture = r.ok().and_then(|v| {
                let format = match text(&v, "contentType") {
                    "image/jpeg" => ImageFormat::Jpeg,
                    "image/png" => ImageFormat::Png,
                    "image/webp" => ImageFormat::Webp,
                    _ => return None,
                };
                let bytes = base64::engine::general_purpose::STANDARD.decode(text(&v, "data")).ok()?;
                Some(Arc::new(Image::from_bytes(format, bytes)))
            });
            this.pictures.insert(id, picture);
        });
    }

    /// The evidence of the current version, each flag on its own.
    fn evidence(&self, e: &Value) -> Vec<Flag> {
        let revision = e["revision"].as_u64().unwrap_or(0);
        let flag = |name, mark, text: String| Flag { name, mark, text };
        let checks: Vec<(&Value, &Value)> = self
            .access
            .iter()
            .filter(|a| !a["lastCheck"].is_null())
            .map(|a| (a, &a["lastCheck"]))
            .collect();
        let good = checks.iter().find(|(_, c)| {
            c["passed"] == true && c["expired"] != true && c["covered"].as_u64().unwrap_or(0) >= revision
        });
        let bad = checks.iter().find(|(_, c)| c["passed"] == false);
        let role = |id: &str| {
            self.coverage["targets"]
                .as_array()
                .and_then(|t| t.iter().find(|x| text(x, "targetId") == id))
                .map(|x| text(x, "role").to_string())
                .unwrap_or_default()
        };
        let copy = checks.iter().find(|(_, c)| {
            c["passed"] == true
                && c["covered"].as_u64().unwrap_or(0) >= revision
                && !matches!(role(text(c, "confirmedTarget")).as_str(), "" | "primary")
        });
        let replicas: Vec<&Value> = self.coverage["targets"]
            .as_array()
            .map(|t| t.iter().filter(|x| text(x, "role") != "primary").collect())
            .unwrap_or_default();
        let picture = self.pictures.get(&format!("{}/thumbnail", key(e))).is_some_and(|p| p.is_some());
        vec![
            flag("Stored", Mark::Filled, "The service holds every part of the file and confirmed the length and checksum of each.".into()),
            flag("Catalog committed", Mark::Filled, format!("The signed history of the vault lists this version, at revision {revision}; this computer checked it.")),
            match (good, bad) {
                (Some((a, c)), _) => flag("Independently recoverable", Mark::Filled, format!(
                    "This computer read {} without the service and found everything up to revision {}, {}.",
                    text(a, "source"), c["covered"], ui::when(c["at"].as_i64().unwrap_or(0)))),
                (None, Some((a, c))) => flag("Independently recoverable", Mark::Failed, format!(
                    "The check of {} failed: {}.", text(a, "source"),
                    c["problem"].as_str().unwrap_or("an object is missing or damaged"))),
                (None, None) if self.access.is_empty() => flag("Independently recoverable", Mark::Hollow,
                    "No read path of your own is set up. Add one under Storage and copies.".into()),
                (None, None) => flag("Independently recoverable", Mark::Pending,
                    "The last check does not cover this version yet.".into()),
            },
            flag("Verified", Mark::Hollow, "Not read back in full on this computer.".into()),
            match copy {
                Some((a, c)) => flag("Backed up", Mark::Filled, format!(
                    "This computer checked the copy at {} up to revision {}.", text(a, "source"), c["covered"])),
                None if replicas.is_empty() => flag("Backed up", Mark::Hollow, "There is no second storage place.".into()),
                None => flag("Backed up", Mark::Pending, format!(
                    "The service reports a copy at {}. It counts once this computer has checked it.",
                    replicas.iter().map(|r| text(r, "targetId")).collect::<Vec<_>>().join(", "))),
            },
            flag("Preview ready", if picture { Mark::Filled } else { Mark::Hollow },
                if picture { "An encrypted preview exists. It says nothing about integrity.".into() }
                else if e["media"].is_null() { "This kind of file has no preview.".into() }
                else { "No preview yet. The file itself is not affected.".into() }),
        ]
    }

    fn open(&mut self, e: &Value, window: &mut Window, cx: &mut Context<Self>) {
        if e["saving"] == true && is_folder(e) {
            return;
        }
        if is_folder(e) {
            self.open_folder(text(e, "id"), window, cx);
        } else {
            self.selected = HashSet::from([text(e, "id").to_string()]);
            self.panel = true;
            cx.notify();
        }
    }

    fn upload_dialog(&mut self, folders: bool, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(paths))) => this.upload(paths, cx),
                Ok(Err(e)) => this.say(format!("The file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Checks every name first, makes the folders, queues what is free and
    /// asks about the rest.
    fn upload(&mut self, chosen: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.can_write() {
            return self.say("The service is unreachable, or this device may not add files.", cx);
        }
        let paths = self.paths.clone();
        let (id, dest) = (self.folder.clone(), self.folder_path());
        self.busy = true;
        cx.spawn(async move |this, cx| {
            let (queued, clashes, problems) = cx
                .background_executor()
                .spawn(async move { queue(&paths, chosen, id, dest) })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                if queued > 0 {
                    this.say(format!("{} queued.", ui::plural(queued, "upload")), cx);
                }
                if !clashes.is_empty() {
                    this.modal = Some(Modal::Clashes { list: clashes, all: false });
                } else if !problems.is_empty() {
                    this.modal = Some(Modal::Note { title: "Some items were not uploaded".into(), lines: problems });
                }
                this.load(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn resolve_clash(&mut self, choice: &'static str, cx: &mut Context<Self>) {
        let Some(Modal::Clashes { list, all }) = &mut self.modal else { return };
        let all = *all;
        let take = |c: &Clash| choice != "newVersion" || !c.folder;
        let mut now = vec![list.remove(0)];
        if all {
            let (go, stay): (Vec<_>, Vec<_>) = std::mem::take(list).into_iter().partition(take);
            now.extend(go);
            *list = stay;
        }
        if list.is_empty() {
            self.modal = None;
            self.refocus = true;
        }
        if choice != "skip" {
            for c in now {
                let r = json!({"op": "upload", "source": c.path, "dest": c.dest, "collision": choice});
                self.ask(r, cx, |this, r, cx| {
                    if let Err(e) = r {
                        this.say(ui::sentence(&e), cx);
                    }
                });
            }
        }
        cx.notify();
    }

    fn download(&mut self, cx: &mut Context<Self>) {
        let files: Vec<String> = self.picked().iter().map(|e| self.path_of(e)).collect();
        if files.is_empty() {
            return;
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download here".into()),
        });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(dir))) => {
                    for f in files {
                        this.ask(json!({"op": "download", "path": f, "dest": dir[0]}), cx, |this, r, cx| {
                            if let Err(e) = r {
                                this.say(ui::sentence(&e), cx);
                            }
                        });
                    }
                    this.say("Downloading. A file that exists there is never replaced.", cx);
                }
                Ok(Err(e)) => this.say(format!("The file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn ask_name(&mut self, modal: Modal, window: &mut Window, cx: &mut Context<Self>) {
        let start = match &modal {
            Modal::Rename { name, .. } => name.clone(),
            _ => String::new(),
        };
        let stem = start.rfind('.').filter(|i| *i > 0).unwrap_or(start.len());
        self.fields.name.update(cx, |f, cx| f.set(&start, Some(0..stem), cx));
        self.modal = Some(modal);
        self.error.clear();
        let f = self.fields.name.read(cx).focus_handle_of();
        window.focus(&f, cx);
        cx.notify();
    }

    fn show_versions(&mut self, e: &Value, cx: &mut Context<Self>) {
        let (id, name) = (text(e, "id").to_string(), text(e, "name").to_string());
        self.view_of("versions", json!({"id": id}), cx, move |this, r, cx| match r {
            Ok(v) => {
                let list = v["versions"].as_array().cloned().unwrap_or_default();
                this.modal = Some(Modal::Versions { id, name, list });
            }
            Err(e) => this.say(ui::sentence(&e), cx),
        });
    }

    fn show_move(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.selected.iter().cloned().collect();
        self.view_of("folders", json!({}), cx, move |this, r, _| {
            let all = r.ok().and_then(|v| v["folders"].as_array().cloned()).unwrap_or_default();
            let mut folders = Vec::new();
            fn add(all: &[Value], parent: &Value, depth: u64, skip: &[String], out: &mut Vec<Value>, top: &str) {
                for f in all.iter().filter(|f| &f["parent"] == parent) {
                    if skip.iter().any(|s| s == text(f, "id")) {
                        continue;
                    }
                    out.push(json!({"id": f["id"], "depth": depth, "name": if parent.is_null() { top } else { text(f, "name") }}));
                    add(all, &f["id"], depth + 1, skip, out, top);
                }
            }
            add(&all, &Value::Null, 0, &ids, &mut folders, &this.title());
            this.modal = Some(Modal::Move { ids, folders });
        });
    }

    fn select(&mut self, i: usize, extend: bool, toggle: bool) {
        let Some(id) = self.rows().get(i).map(|e| text(e, "id").to_string()) else { return };
        if extend {
            let (a, b) = (self.anchor.min(i), self.anchor.max(i));
            self.selected = self.rows()[a..=b].iter().map(|e| text(e, "id").to_string()).collect();
        } else if toggle {
            if !self.selected.remove(&id) {
                self.selected.insert(id);
            }
            self.anchor = i;
        } else {
            self.selected = HashSet::from([id]);
            self.anchor = i;
        }
        self.cursor = i;
    }

    fn list_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.rows().len();
        let m = e.keystroke.modifiers;
        let across = self.across(window);
        let to = match e.keystroke.key.as_str() {
            "down" => Some(self.cursor + across),
            "up" => Some(self.cursor.checked_sub(across).unwrap_or(self.cursor)),
            "right" if self.grid => Some(self.cursor + 1),
            "left" if self.grid => Some(self.cursor.saturating_sub(1)),
            "home" => Some(0),
            "end" => Some(n),
            "pagedown" => Some(self.cursor + 15),
            "pageup" => Some(self.cursor.saturating_sub(15)),
            _ => None,
        };
        if let Some(to) = to {
            if n > 0 {
                let to = to.min(n - 1);
                self.select(to, m.shift, false);
                self.scroll.scroll_to_item(to / across, ScrollStrategy::Nearest);
            }
            cx.stop_propagation();
            return cx.notify();
        }
        let at = self.rows().get(self.cursor).cloned();
        match e.keystroke.key.as_str() {
            "enter" => {
                if let Some(e) = at {
                    self.open(&e, window, cx);
                }
            }
            "space" => {
                self.select(self.cursor, false, false);
                self.panel = !self.panel;
            }
            "f2" if self.can_write() && self.selected.len() == 1 => {
                if let Some(e) = self.picked().first() {
                    let modal = Modal::Rename { id: text(e, "id").into(), name: text(e, "name").into() };
                    self.ask_name(modal, window, cx);
                }
            }
            "menu" | "f10" if e.keystroke.key == "menu" || m.shift => {
                if self.selected.is_empty() {
                    self.select(self.cursor, false, false);
                }
                self.open_actions(gpui::point(px(300.), px(110.)), window, cx);
            }
            "delete" if self.can_write() => self.trash_picked(cx),
            "backspace" => {
                let path = self.listing["path"].as_array().cloned().unwrap_or_default();
                if !path.is_empty() {
                    let up = path.len().checked_sub(2).map_or(text(&self.vault, "root").to_string(), |i| text(&path[i], "id").to_string());
                    self.open_folder(&up, window, cx);
                }
            }
            "a" if m.control => self.selected = self.rows().iter().map(|e| text(e, "id").to_string()).collect(),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.error.clear();
        if self.dismiss_menu() {
            window.focus(&self.list.clone(), cx);
            return cx.notify();
        }
        if self.modal.take().is_none() {
            if self.found.is_some() {
                self.fields.search.update(cx, |f, cx| f.set("", None, cx));
            } else if self.panel {
                self.panel = false;
            } else {
                self.selected.clear();
            }
        }
        self.refocus = true;
        cx.notify();
    }
}

/// Queues chosen files and folders below a vault folder. Folders are made
/// first, so that empty ones are kept; links and special files are named.
fn queue(paths: &Paths, chosen: Vec<PathBuf>, id: String, dest: String) -> (usize, Vec<Clash>, Vec<String>) {
    let view = |name: &str, params: Value| ipc::call(paths, json!({"op": "view", "view": name, "params": params}));
    let (mut queued, mut clashes, mut problems) = (0, Vec::new(), Vec::new());
    let mut work = vec![(chosen, id, dest)];
    while let Some((items, id, dest)) = work.pop() {
        let mut named: Vec<(PathBuf, String)> = Vec::new();
        for p in items {
            match p.file_name().and_then(|n| n.to_str()) {
                Some(n) => named.push((p.clone(), n.to_string())),
                None => problems.push(format!("{}: the name is not valid text", p.display())),
            }
        }
        let names: Vec<&str> = named.iter().map(|(_, n)| n.as_str()).collect();
        let sources: Vec<String> = named.iter().map(|(p, _)| p.parent().map(|d| d.display().to_string()).unwrap_or_default()).collect();
        let checked = match view("preflight", json!({"id": id, "names": names, "sources": sources})) {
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
                        view("newFolder", json!({"id": id, "name": name, "alike": c["alike"]})).map(|v| text(&v, "id").to_string())
                    } else if state == "identical" && there["kind"] == "folder" {
                        Ok(text(there, "id").to_string())
                    } else {
                        Err(format!("{} is in the way", text(there, "name")))
                    };
                    let list: Result<Vec<PathBuf>, String> = std::fs::read_dir(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|d| d.map(|e| e.map(|e| e.path()).map_err(|e| e.to_string())).collect());
                    match (inner, list) {
                        (Ok(inner), Ok(list)) => {
                            let to = if dest == "/" { format!("/{name}") } else { format!("{dest}/{name}") };
                            work.push((list, inner, to));
                        }
                        (Err(e), _) | (_, Err(e)) => problems.push(format!("{name}: {e}")),
                    }
                }
                _ if !meta.is_file() => problems.push(format!("{name}: a link or a special file is not uploaded")),
                "ok" => match ipc::call(paths, json!({"op": "upload", "source": path, "dest": dest, "collision": "ask", "alike": c["alike"]})) {
                    Ok(_) => queued += 1,
                    Err(e) => problems.push(format!("{name}: {e}")),
                },
                _ => clashes.push(Clash {
                    path,
                    dest: dest.clone(),
                    existing: text(there, "name").into(),
                    same: state == "identical",
                    folder: there["kind"] == "folder",
                }),
            }
        }
    }
    (queued, clashes, problems)
}

// -- what the window shows --------------------------------------------------------------------

type El = AnyElement;
type Handler = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>;

impl Drive {
    fn field(&self, t: Theme, label: &str, f: &Entity<TextInput>) -> El {
        div().flex().flex_col().gap(px(4.)).child(div().text_color(t.text_2).child(label.to_string())).child(f.clone()).into_any_element()
    }

    fn card(&self, t: Theme, title: &str, body: Vec<El>) -> El {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .child(div().w(px(500.)).px(px(2.)).flex().items_center().gap(px(8.))
                .child(icon("vault", t.text))
                .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Drive"))
                .child(div().text_color(t.text_2).child(text(&self.status, "service").trim_start_matches("https://").to_string())))
            .child(
                div()
                    .w(px(500.))
                    .p(px(26.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(t.border)
                    .bg(t.surface)
                    .child(heading(title, 20.))
                    .children(body)
                    .when(!self.error.is_empty(), |d| d.child(div().id("error").role(Role::Alert).aria_label(self.error.clone()).text_color(t.failure).child(self.error.clone()))),
            )
            .into_any_element()
    }

    fn gate(&mut self, t: Theme, cx: &mut Context<Self>) -> El {
        let line = |s: &str| div().text_color(t.text_2).child(s.to_string()).into_any_element();
        match self.phase.clone() {
            Phase::Asking => state(t, if self.moving.is_some() { "Setting this computer up again." } else { "" }).size_full().into_any_element(),
            Phase::NoDaemon(_) => self.card(t, "The drive is not running", vec![
                line("The background service of this computer keeps your keys and transfers. This window only controls it."),
                row().child(button(t, "start", "Start it", Kind::Primary, true, cx.listener(|this, _, _, cx| this.start_daemon(cx)))).into_any_element(),
            ]),
            Phase::Locked => self.card(t, "Unlock", vec![
                self.field(t, "Unlock passphrase", &self.fields.unlock),
                row().child(button(t, "unlock", if self.busy { "Unlocking…" } else { "Unlock" }, Kind::Primary, !self.busy, cx.listener(|this, _, w, cx| this.unlock(w, cx))))
                    .when(self.status["keyring"]["on"] == true && self.has_keyring(), |d| d.child(button(t, "unlock-keyring", "Unlock with the keyring", Kind::Plain, !self.busy, cx.listener(|this, _, _, cx| {
                        this.busy = true;
                        this.error.clear();
                        this.ask(json!({"op": "unlock-keyring"}), cx, |this, r, _| {
                            this.busy = false;
                            if let Err(e) = r {
                                this.error = ui::sentence(&e);
                            }
                        });
                        cx.notify();
                    }))))
                    .into_any_element(),
            ]),
            _ => match self.setup.clone() {
                Setup::Choose => self.card(t, "Set up this computer", [vec![
                    div().when(self.status["removed"] == true, |d| d.child(div().id("removed").role(Role::Alert).text_color(t.pending)
                        .child("An owner device removed this computer from its vault. Its keys and cached data were deleted here; files that you downloaded stay."))).into_any_element(),
                    line("Create a vault, or join the one you already have."),
                    line("The operator of the service sees your account, addresses, times and sizes. It never sees names, content, previews or keys."),
                    line("The protocol has not had its external review. Keep another copy of files you cannot replace."),
                    row()
                        .child(button(t, "create", "Create a new vault", Kind::Primary, true, cx.listener(|this, _, w, cx| this.begin(Setup::Create, w, cx))))
                        .child(button(t, "join", "Join an existing vault", Kind::Plain, true, cx.listener(|this, _, w, cx| this.begin(Setup::Join, w, cx))))
                        .into_any_element(),
                ], self.kept(t, cx)].into_iter().flatten().collect()),
                Setup::Waiting { code } => self.card(t, "Join your vault", vec![
                    line("On a device that owns the vault, open Devices and enter this code there."),
                    div().id("code").role(Role::Label).aria_label(code.clone()).py(px(14.)).rounded(px(6.)).bg(t.sunken).flex().justify_center()
                        .font_family("JetBrains Mono").text_size(px(20.)).child(code.clone()).into_any_element(),
                    line("The code proves that the service did not put another key in between, so copy it only from this screen. Waiting for the owner device."),
                    row().child(button(t, "copy-code", "Copy the code", Kind::Primary, true, cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()));
                        this.say("The code is copied.", cx);
                        cx.notify();
                    }))).child(button(t, "back", "Cancel", Kind::Plain, true, cx.listener(|this, _, _, cx| { { this.setup = Setup::Choose; this.refocus = true; } cx.notify() }))).into_any_element(),
                ]),
                step => {
                    let create = step == Setup::Create;
                    let f = &self.fields;
                    let service = f.service.read(cx).text().trim().to_string();
                    let account = self.status["account"].clone();
                    let words = if self.signed_in(&service) {
                        "You are signed in.".to_string()
                    } else if account["waiting"] == true {
                        "Waiting for the browser.".into()
                    } else {
                        account["error"].as_str().map(ui::sentence).unwrap_or_else(|| "Signing in opens your browser. It identifies your account and never unlocks your files.".into())
                    };
                    self.card(t, if create { "Create a vault" } else { "Join your vault" }, vec![
                        self.field(t, "Address of the service", &f.service),
                        row()
                            .child(button(t, "sign-in", "Sign in", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.sign_in(service.clone(), cx))))
                            .child(div().flex_1().text_color(t.text_2).child(words))
                            .into_any_element(),
                        div().when(create, |d| d.child(self.field(t, "Name of the vault", &f.vault))).into_any_element(),
                        self.field(t, "Name of this computer", &f.device),
                        self.field(t, "Unlock passphrase for this computer", &f.pass),
                        self.field(t, "Repeat it", &f.again),
                        div().when(self.has_keyring(), |d| d.child(ui::check(t, "keyring", "Unlock when I sign in to this computer", self.keyring, cx.listener(|this, _, _, cx| {
                            this.keyring = !this.keyring;
                            cx.notify();
                        })))).into_any_element(),
                        line(if create { "Next you choose where to save the recovery kit, and then open it again from there. That restores a test file with the kit alone, to prove that it works." } else { "This computer then shows a code for you to type on the owner device." }),
                        row()
                            .child(button(t, "go", if self.busy { "Working…" } else if create { "Save the kit and create" } else { "Show the code" }, Kind::Primary, !self.busy, cx.listener(move |this, _, _, cx| this.enroll(create, cx))))
                            .child(button(t, "back", "Back", Kind::Plain, true, cx.listener(|this, _, _, cx| { { this.setup = Setup::Choose; this.refocus = true; } this.error.clear(); cx.notify() })))
                            .into_any_element(),
                    ])
                }
            },
        }
    }

    fn sidebar(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let live = self.jobs.iter().filter(|j| !matches!(text(j, "state"), "complete" | "canceled" | "failed")).count();
        let stuck = self.jobs.iter().filter(|j| matches!(text(j, "state"), "blocked" | "failed")).count();
        let count = if stuck > 0 { format!("{stuck} need you") } else if live > 0 { format!("{live} active") } else { String::new() };
        let item = |id: &'static str, name: &'static str, label: &'static str, view: View, note: String, cx: &mut Context<Self>| {
            let on = self.view == view;
            let spoken = if note.is_empty() { label.to_string() } else { format!("{label}, {note}") };
            nav(t, id, spoken, on)
                .on_click(cx.listener(move |this, _, _, cx| this.go(view, cx)))
                .child(icon(name, t.text))
                .child(div().flex_1().child(label))
                .child(div().text_color(t.text_2).text_size(px(12.)).child(note))
        };
        let root = text(&self.vault, "root").to_string();
        let title = self.title();
        div()
            .id("sidebar")
            .role(Role::Navigation)
            .aria_label("Vault")
            .w(px(240.))
            .flex_none()
            .h_full()
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(1.))
            .bg(t.sunken)
            .border_r_1()
            .border_color(t.border)
            .child(nav(t, "root", title.clone(), self.view == View::Files && self.folder == text(&self.vault, "root")).font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(move |this, _, w, cx| this.open_folder(&root, w, cx)))
                .child(icon("vault", t.text)).child(div().truncate().child(title)))
            .when(self.owner() && self.vault["recovery"] != "recovery-ready", |d| {
                d.child(nav(t, "kit", "Recovery kit not tested".into(), false).text_color(t.pending)
                    .on_click(cx.listener(|this, _, _, cx| this.go(View::Settings, cx)))
                    .child(icon("warn", t.pending)).child("Recovery kit not tested"))
            })
            .child(self.tree(t, cx))
            .child(div().h(px(12.)).flex_none())
            .child(item("nav-transfers", "transfers", "Transfers", View::Transfers, count, cx))
            .child(item("nav-trash", "trash", "Trash", View::Trash, String::new(), cx))
            .child(div().flex_1().min_h(px(12.)))
            .child(item("nav-storage", "storage", "Storage and copies", View::Storage, String::new(), cx))
            .child(item("nav-devices", "devices", "Devices", View::Devices, String::new(), cx))
            .child(item("nav-settings", "settings", "Settings", View::Settings, String::new(), cx))
            .child(nav(t, "nav-lock", "Lock".into(), false)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.forget();
                    this.ask(json!({"op": "lock"}), cx, |_, _, _| {});
                }))
                .child(icon("lock", t.text)).child("Lock"))
            .into_any_element()
    }

    /// The folders of the vault under its name, unfolded where the owner
    /// asked for it.
    fn tree(&self, t: Theme, cx: &mut Context<Self>) -> El {
        fn walk<'a>(this: &'a Drive, parent: &str, depth: usize, out: &mut Vec<(&'a Value, usize, bool)>) {
            for f in this.folders.iter().filter(|f| text(f, "parent") == parent) {
                let id = text(f, "id");
                let kids = this.folders.iter().any(|k| text(k, "parent") == id);
                out.push((f, depth, kids));
                if kids && this.unfolded.contains(id) {
                    walk(this, id, depth + 1, out);
                }
            }
        }
        let mut rows = Vec::new();
        let root = text(&self.vault, "root");
        if !root.is_empty() {
            walk(self, root, 0, &mut rows);
        }
        div().id("tree").min_h(px(0.)).overflow_y_scroll().flex().flex_col().gap(px(1.)).children(rows.into_iter().enumerate().map(|(i, (f, depth, kids))| {
            let (id, name) = (text(f, "id").to_string(), text(f, "name").to_string());
            let (to, unfolded) = (id.clone(), self.unfolded.contains(&id));
            let on = self.view == View::Files && self.folder == id;
            nav(t, ("folder", i), name.clone(), on)
                .gap(px(4.))
                .pl(px(8. + 14. * depth as f32))
                .on_click(cx.listener(move |this, _, w, cx| this.open_folder(&to, w, cx)))
                .child(div().id(("fold", i)).size(px(14.)).flex_none().flex().items_center().justify_center().when(kids, |d| {
                    d.role(Role::Button).aria_label(format!("Folders in {name}")).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if !this.unfolded.remove(&id) {
                            this.unfolded.insert(id.clone());
                        }
                        cx.notify();
                    })).child(gpui::svg().path(if unfolded { "down" } else { "right" }).size(px(10.)).text_color(t.text_2))
                }))
                .child(icon("folder", t.text))
                .child(div().ml(px(4.)).min_w(px(0.)).truncate().child(name))
        })).into_any_element()
    }

    fn toolbar(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let write = self.can_write();
        let picked = self.picked();
        let mut crumbs = vec![(self.title(), text(&self.vault, "root").to_string())];
        for c in self.listing["path"].as_array().into_iter().flatten() {
            crumbs.push((text(c, "name").into(), text(c, "id").into()));
        }
        let last = crumbs.len() - 1;
        let mut path = div().flex_1().min_w(px(0.)).flex().items_center().overflow_hidden();
        for (i, (name, id)) in crumbs.into_iter().enumerate() {
            if i > 0 {
                path = path.child(div().text_color(t.text_2).child("/"));
            }
            path = path.child(
                button(t, ("crumb", i), name, Kind::Quiet, true, cx.listener(move |this, _, w, cx| this.open_folder(&id, w, cx)))
                    .px(px(5.))
                    .when(i == last, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(i != last, |d| d.text_color(t.text_2)),
            );
        }
        // The words of the path start on the edge, not its first button.
        bar(t).pl(px(10.))
            .child(path)
            .when(!picked.is_empty(), |d| {
                let label = if picked.len() == 1 { "Actions".to_string() } else { format!("{} selected", picked.len()) };
                d.child(button(t, "actions", label, Kind::Plain, true, cx.listener(|this, c: &gpui::ClickEvent, w, cx| this.open_actions(c.position() + gpui::point(px(-60.), px(20.)), w, cx))))
            })
            .child(button(t, "upload", "Upload", Kind::Primary, write, cx.listener(|this, c: &gpui::ClickEvent, w, cx| this.open_upload(c.position() + gpui::point(px(-60.), px(20.)), w, cx))))
            .child(button(t, "new-folder", "New folder", Kind::Plain, write, cx.listener(|this, _, w, cx| this.ask_name(Modal::NewFolder, w, cx))))
            .child(div().w(px(190.)).child(self.fields.search.clone()))
            .child(icon_button(t, "view", if self.grid { "list" } else { "grid" }, if self.grid { "Show as list" } else { "Show as grid" }, cx.listener(|this, _, _, cx| this.switch_grid(cx))))
            .into_any_element()
    }

    fn files(&mut self, t: Theme, window: &Window, cx: &mut Context<Self>) -> El {
        let n = self.rows().len();
        let focused = self.list.is_focused(window);
        let body: El = if !self.error.is_empty() && self.modal.is_none() {
            state(t, &self.error).into_any_element()
        } else if self.listing.is_null() {
            div().p(px(12.)).flex().flex_col().gap(px(20.)).children((0..8).map(|_| div().h(px(10.)).w(px(260.)).rounded(px(4.)).bg(t.press()))).into_any_element()
        } else if n == 0 {
            if self.found.is_some() {
                empty(t, "No name matches", "The search looks at names in the whole vault, not inside files.")
            } else {
                empty(t, "This folder is empty", "Drop files here, or use Upload. They are encrypted on this computer before they are sent.")
            }.into_any_element()
        } else {
            let across = self.across(window);
            let grid = self.grid;
            // Older results stay, dimmed, until those of the present text come.
            let old = self.found.is_some() && self.fields.search.read(cx).text() != self.found_for;
            uniform_list(if grid { "tiles" } else { "rows" }, n.div_ceil(across), cx.processor(move |this, range: Range<usize>, _, cx| {
                let n = this.rows().len();
                this.want(range.start * across..range.end * across, cx);
                range.map(|r| if grid {
                    div().h(px(TILE.1)).px(px(8.)).pt(px(8.)).flex().gap(px(8.))
                        .children((r * across..((r + 1) * across).min(n)).map(|i| this.tile(t, i, focused, cx)))
                        .into_any_element()
                } else {
                    this.row(t, r, focused, cx)
                }).collect::<Vec<_>>()
            }))
            .track_scroll(&self.scroll)
            .flex_1()
            .when(old, |d| d.opacity(0.5))
            .into_any_element()
        };
        let head = |s: &str| div().text_color(t.text_2).text_size(px(12.)).child(s.to_string());
        div()
            .id("files")
            .role(Role::ListBox)
            .aria_label(if self.found.is_some() { "Search results" } else { "Files" })
            .track_focus(&self.list)
            .on_key_down(cx.listener(Self::list_key))
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(t.selected()))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, _, cx| this.upload(dropped.0.to_vec(), cx)))
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .when_some(self.found.as_ref(), |d, f| {
                d.child(bar(t).child(div().flex_1().text_color(t.text_2).child(format!("{} on this device", if n == 1 { "1 match".into() } else { format!("{n} matches") })))
                    .when(f["coverage"]["indexed"] != f["coverage"]["total"], |d| d.child("Some items are not indexed yet"))
                    .child(button(t, "clear", "Clear search", Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx)))))
            })
            .when(n > 0 && !self.grid, |d| d.child(
                columns().h(px(28.)).border_b_1().border_color(t.border)
                    .child(div().flex_1().flex().child(self.sorter(t, "by-name", "Name", By::Name, cx)))
                    .child(div().w(px(84.)).child(head("Evidence")))
                    .child(div().w(px(84.)).flex().justify_end().child(self.sorter(t, "by-size", "Size", By::Size, cx)))
                    .child(div().w(px(150.)).flex().justify_end().child(self.sorter(t, "by-time", "Modified", By::Time, cx)))))
            .child(body)
            .into_any_element()
    }

    /// The latest transfer of an item, unless it ended well: its state, with
    /// the reason when it is stalled, and whether it is. Jobs come oldest
    /// first, and what a later one did replaces an earlier failure.
    fn moving_words(&self, e: &Value) -> Option<(String, bool)> {
        let path = self.path_of(e);
        let j = self.jobs.iter().rev().find(|j| j["vaultPath"].as_str() == Some(&path))?;
        let state = text(j, "state");
        if matches!(state, "complete" | "canceled") {
            return None;
        }
        let stuck = matches!(state, "blocked" | "failed" | "waitingForNetwork");
        let word = job_word(state);
        let reason = text(j, "reason");
        Some((if stuck && !reason.is_empty() { format!("{word}: {reason}") } else { word }, stuck))
    }

    /// What a screen reader says of an item: its worst state first.
    fn spoken(&self, e: &Value, flags: &[Flag]) -> String {
        let name = text(e, "name");
        if is_folder(e) {
            return format!("Folder {name}{}", if e["saving"] == true { ", saving" } else { "" });
        }
        let f = self.facts.get(&key(e));
        let bytes = f.and_then(|f| f["size"].as_u64()).map(ui::size).unwrap_or_default();
        let at = f.and_then(|f| f["mtimeMs"].as_i64()).map(|m| ui::time(m / 1000)).unwrap_or_default();
        let worst = flags.iter().find(|f| f.mark == Mark::Failed).or(flags.iter().find(|f| f.mark == Mark::Pending));
        let transfer = self.moving_words(e).map(|(w, _)| format!("{w}. ")).unwrap_or_default();
        format!("{transfer}{}. {name}, {bytes}, {at}", worst.map_or("Stored and committed".into(), |w| format!("{} {}", w.name, w.mark.word())))
    }

    fn row(&self, t: Theme, i: usize, focused: bool, cx: &mut Context<Self>) -> El {
        let e = &self.rows()[i];
        let f = self.facts.get(&key(e));
        let name = text(e, "name").to_string();
        let folder = is_folder(e);
        let flags = if folder { Vec::new() } else { self.evidence(e) };
        let bytes = f.and_then(|f| f["size"].as_u64()).map(ui::size).unwrap_or_default();
        let at = f.and_then(|f| f["mtimeMs"].as_i64()).map(|m| ui::time(m / 1000)).unwrap_or_default();
        let picture = self.pictures.get(&format!("{}/thumbnail", key(e))).cloned().flatten();
        let spoken = self.spoken(e, &flags);
        self.item(t, i, focused, spoken, cx)
            .flex().items_center().gap(px(12.)).px(px(16.)).flex_none()
            .h(px(32.))
            .w_full()
            .child(
                div().flex_1().min_w(px(0.)).flex().items_center().gap(px(8.))
                    // Names start on one line, whether a picture or an icon is before them.
                    .child(div().size(px(22.)).flex_none().flex().items_center().justify_center().child(match picture {
                        Some(p) => img(p).size(px(22.)).object_fit(gpui::ObjectFit::Cover).rounded(px(3.)).overflow_hidden().flex_none().into_any_element(),
                        None => icon(if folder { "folder" } else { "file" }, t.text).into_any_element(),
                    }))
                    .child(div().truncate().child(name))
                    .when(e["saving"] == true, |d| d.child(div().text_color(t.text_2).text_size(px(12.)).child("Saving")))
                    .when_some(self.moving_words(e), |d, (words, stuck)| d.child(div().truncate().text_color(if stuck { t.pending } else { t.text_2 }).text_size(px(12.)).child(words)))
                    .when(self.found.is_some(), |d| {
                        let p = text(e, "path");
                        d.child(div().truncate().text_color(t.text_2).text_size(px(12.)).child(p[..p.len() - text(e, "name").len()].to_string()))
                    })
                    .when(e["similar"] == true, |d| d.child(div().px(px(5.)).rounded(px(4.)).border_1().border_color(t.pending).text_color(t.pending).text_size(px(11.)).child("similar names"))),
            )
            .child(div().w(px(84.)).child(ui::strip(t, &flags, false)))
            .child(div().w(px(84.)).flex().justify_end().text_color(t.text_2).child(bytes))
            .child(div().w(px(150.)).flex().justify_end().text_color(t.text_2).child(at))
            .into_any_element()
    }

    /// Opens the player of this computer on the verified video and says
    /// which form of it plays.
    fn play(&mut self, path: &str, original: bool, cx: &mut Context<Self>) {
        let request = json!({"op": "play", "path": path, "original": original});
        self.ask(request, cx, |this, r, cx| match r {
            Ok(v) => {
                let bytes = ui::size(v["size"].as_u64().unwrap_or(0));
                this.say(
                    if v["playing"] == "copy" {
                        format!("Playing the streaming copy, {} by {}, {bytes}.", v["width"], v["height"])
                    } else {
                        format!("Playing the original, {bytes}.")
                    },
                    cx,
                );
                cx.open_url(text(&v, "url"));
            }
            Err(e) => this.say(ui::sentence(&e), cx),
        });
    }

    fn side(&mut self, t: Theme, narrow: bool, cx: &mut Context<Self>) -> El {
        let picked = self.picked();
        let one = (picked.len() == 1).then(|| picked[0].clone());
        let title = one.as_ref().map_or("Preview".to_string(), |e| text(e, "name").into());
        let marks = one.as_ref().filter(|e| !is_folder(e)).map(|e| self.evidence(e));
        let mut body = div().id("side").overflow_y_scroll().flex_1().p(px(12.)).flex().flex_col().gap(px(14.));
        match one.filter(|e| !is_folder(e)) {
            None => body = body.child(div().text_color(t.text_2).child(if picked.len() > 1 { format!("{} items selected.", picked.len()) } else { "Select a file to see it here.".into() })),
            Some(e) => {
                let video = e["media"] == "video-poster";
                let role = if video { "poster" } else { "preview" };
                if !e["media"].is_null() {
                    self.want_picture(&e, role, cx);
                }
                let picture = self.pictures.get(&format!("{}/{role}", key(&e))).cloned().flatten();
                let flags = self.evidence(&e);
                let f = self.facts.get(&key(&e)).cloned().unwrap_or(Value::Null);
                let path = self.path_of(&e);
                let whole = path.clone();
                let entry = e.clone();
                body = body
                    .child(div().h(px(200.)).flex_none().rounded(px(6.)).bg(t.sunken).flex().items_center().justify_center().overflow_hidden().child(match picture {
                        Some(p) => img(p).size_full().object_fit(gpui::ObjectFit::Contain).into_any_element(),
                        None => div().p(px(16.)).text_color(t.text_2).child(if e["media"].is_null() { "This kind of file has no preview." } else { "Preview pending. The file itself is complete." }).into_any_element(),
                    }))
                    .child(row()
                        .when(video, |d| d.child(button(t, "play", "Play", Kind::Plain, self.online, cx.listener(move |this, _, _, cx| {
                            this.play(&path, false, cx);
                        }))))
                        .when(video, |d| d.child(button(t, "play-original", "Play original", Kind::Plain, self.online, cx.listener(move |this, _, _, cx| {
                            this.play(&whole, true, cx);
                        }))))
                        .child(button(t, "side-download", "Download", Kind::Plain, self.online, cx.listener(|this, _, _, cx| this.download(cx))))
                        .child(button(t, "versions", match e["versions"].as_u64() { Some(n) if n > 1 => format!("{n} versions"), _ => "Versions".into() }, Kind::Plain, true, cx.listener(move |this, _, _, cx| this.show_versions(&entry, cx)))))
                    .child(facts(t, vec![
                        ("Size", f["size"].as_u64().map(ui::size).unwrap_or_default()),
                        ("Modified", f["mtimeMs"].as_i64().map(|m| ui::when(m / 1000)).unwrap_or_default()),
                        ("Revision", e["revision"].to_string()),
                    ]))
                    .child(heading("Evidence", 13.))
                    .children(flags.iter().enumerate().map(|(i, f)| {
                        div().flex().gap(px(8.))
                            .child(div().pt(px(3.)).child(ui::glyph(t, i, f.mark, true, 13.)))
                            .child(div().flex_1().min_w(px(0.)).flex().flex_col()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(if f.mark == Mark::Filled { f.name.to_string() } else { format!("{}: {}", f.name, f.mark.word()) }))
                                .child(div().text_color(t.text_2).child(f.text.clone())))
                    }));
            }
        }
        div().id("panel").role(Role::Complementary).aria_label("Preview").h_full().flex().flex_col().bg(t.surface).border_l_1().border_color(t.border)
            .map(|d| if narrow { d.occlude().absolute().inset_0() } else { d.w(px(PANEL)).flex_none() })
            .child(bar(t).child(div().flex_1().truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                .when_some(marks, |d, m| d.child(ui::strip(t, &m, true)))
                .child(icon_button(t, "close-panel", "close", "Close the preview", cx.listener(|this, _, _, cx| { this.panel = false; cx.notify() }))))
            .child(body)
            .into_any_element()
    }

    fn page(&self, t: Theme, title: &str, actions: Vec<El>, body: Vec<El>) -> El {
        div().flex_1().min_w(px(0.)).h_full().flex().flex_col()
            .child(bar(t).child(div().flex_1().child(heading(title, 15.))).children(actions))
            .child(div().id("page").overflow_y_scroll().flex_1().px(px(16.)).pt(px(20.)).pb(px(80.)).child(div().max_w(px(860.)).flex().flex_col().gap(px(10.)).children(body)))
            .into_any_element()
    }

    /// Pauses, resumes or cancels one job.
    fn job_op(what: &'static str, id: i64, cx: &mut Context<Self>) -> Handler {
        Box::new(cx.listener(move |this, _, _, cx| {
            this.ask(json!({"op": what, "job": id}), cx, |this, r, cx| {
                if let Err(e) = r {
                    this.say(ui::sentence(&e), cx)
                }
            })
        }))
    }

    /// Resumes a blocked job with the choice that fits its reason.
    fn resolve_job(&mut self, id: i64, how: &'static str, cx: &mut Context<Self>) {
        let request = json!({"op": "resume", "job": id, "resolution": how});
        let send = |this: &mut Self, request: Value, cx: &mut Context<Self>| {
            this.ask(request, cx, |this, r, cx| {
                if let Err(e) = r {
                    this.say(ui::sentence(&e), cx)
                }
            })
        };
        if how != "folder" {
            return send(self, request, cx);
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download here".into()),
        });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(dir))) => {
                    let mut request = request;
                    request["folder"] = json!(dir[0]);
                    send(this, request, cx)
                }
                Ok(Err(e)) => this.say(format!("The file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn prioritize(id: i64, to: i64, cx: &mut Context<Self>) -> Handler {
        Box::new(cx.listener(move |this, _, _, cx| {
            this.ask(json!({"op": "priority", "job": id, "priority": to}), cx, |this, r, cx| {
                if let Err(e) = r {
                    this.say(ui::sentence(&e), cx)
                }
            })
        }))
    }

    fn transfers(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let live = self.jobs.iter().any(|j| matches!(text(j, "state"), "queued" | "preparing" | "transferring" | "waitingForNetwork"));
        let paused = self.jobs.iter().any(|j| text(j, "state") == "paused");
        let mut actions = Vec::new();
        if live {
            actions.push(button(t, "pause-all", "Pause all", Kind::Plain, true, cx.listener(|this, _, _, cx| this.ask(json!({"op": "pause"}), cx, |_, _, _| {}))).into_any_element());
        }
        if paused {
            actions.push(button(t, "resume-all", "Resume all", Kind::Plain, true, cx.listener(|this, _, _, cx| this.ask(json!({"op": "resume"}), cx, |_, _, _| {}))).into_any_element());
        }
        let mut body: Vec<El> = Vec::new();
        if self.jobs.is_empty() {
            body.push(empty(t, "No transfers", "Drop files into a folder to upload them. What moves shows here, with the reason when it stops.").into_any_element());
        }
        // What needs the owner first, then what moves, then what ended.
        let group = |j: &Value| match text(j, "state") { "blocked" | "failed" => 0, "complete" | "canceled" => 2, _ => 1 };
        let mut jobs: Vec<&Value> = self.jobs.iter().collect();
        jobs.sort_by_key(|j| group(j));
        let mut last = usize::MAX;
        for j in jobs {
            let g = group(j);
            if g != last {
                body.push(if last == usize::MAX { div() } else { div().pt(px(18.)) }.child(heading(["Needs you", "In progress", "Finished"][g], 13.)).into_any_element());
                last = g;
            }
            let id = j["job"].as_i64().unwrap_or(0);
            let s = text(j, "state").to_string();
            let (size, done) = (j["size"].as_u64().unwrap_or(0), j["confirmedBytes"].as_u64().unwrap_or(0));
            let part = if s == "complete" { 1. } else if size > 0 { (done as f32 / size as f32).min(1.) } else { 0. };
            let color = match s.as_str() { "failed" => t.failure, "blocked" | "waitingForNetwork" => t.pending, _ => t.text_2 };
            let word = job_word(&s);
            let reason = text(j, "reason");
            let mut note = if reason.is_empty() { word } else { format!("{word}: {reason}") };
            let speed = j["bytesPerSecond"].as_u64().unwrap_or(0);
            if s == "transferring" && speed > 0 {
                note += &format!(", {} per second, {} left", ui::size(speed), ui::lasts(size.saturating_sub(done) / speed));
            }
            if let Some(at) = j["expiresAt"].as_i64() {
                note += &format!(". Starts over unless it resumes by {}", ui::when(at));
            }
            if let Some(what) = j["incident"].as_str() {
                note += &format!(". {}", ui::sentence(what));
            }
            let first = j["priority"].as_i64().unwrap_or(0);
            if first != 0 && !matches!(s.as_str(), "complete" | "canceled" | "failed") {
                note += if first > 0 { ". Goes first" } else { ". Goes last" };
            }
            let name = j["name"].as_str().unwrap_or("Locked transfer").to_string();
            let op = |what: &'static str, cx: &mut Context<Self>| Self::job_op(what, id, cx);
            body.push(line(t)
                .when(g == 2, |d| d.min_h(px(36.)).py(px(3.)))
                .child(icon(if text(j, "direction") == "upload" { "upload" } else { "download" }, if g == 2 { t.text_2 } else { t.text }))
                .child(if g == 2 {
                    div().flex_1().min_w(px(0.)).flex().items_center().gap(px(10.)).child(div().truncate().child(name.clone())).child(div().flex_none().text_size(px(12.)).text_color(color).child(note))
                } else {
                    div().flex_1().min_w(px(0.)).flex().flex_col().child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(name.clone())).child(div().text_size(px(12.)).text_color(color).child(note))
                })
                .when(g != 2 && s != "failed", |d| d.child(div().w(px(150.)).h(px(4.)).rounded(px(2.)).bg(t.press()).child(div().h_full().rounded(px(2.)).bg(t.accent).w(gpui::relative(part)))))
                .child(div().w(px(150.)).flex().justify_end().text_color(t.text_2).child(if part > 0. && part < 1. { format!("{} of {}", ui::size(done), ui::size(size)) } else { ui::size(size) }))
                .child(div().min_w(px(150.)).flex_none().flex().justify_end().gap(px(4.))
                    .when(!matches!(s.as_str(), "complete" | "canceled" | "failed" | "publishing") && self.jobs.len() > 1, |d| {
                        let set = |to: i64, cx: &mut Context<Self>| Self::prioritize(id, to, cx);
                        d.when(first < 1, |d| d.child(button(t, ("first", id as usize), "↑", Kind::Quiet, true, set(first + 1, cx)).aria_label(format!("{name} goes earlier")).px(px(6.))))
                            .when(first > -1, |d| d.child(button(t, ("later", id as usize), "↓", Kind::Quiet, true, set(first - 1, cx)).aria_label(format!("{name} goes later")).px(px(6.))))
                    })
                    .when(matches!(s.as_str(), "queued" | "preparing" | "transferring" | "waitingForNetwork"), |d| d.child(icon_button(t, ("pause", id as usize), "pause", format!("Pause {name}"), op("pause", cx))))
                    .when(s == "paused", |d| d.child(icon_button(t, ("resume", id as usize), "play", format!("Resume {name}"), op("resume", cx))))
                    .when(s == "waitingForNetwork", |d| d.child(icon_button(t, ("now", id as usize), "play", format!("Try {name} now"), op("resume", cx))))
                    .when(s == "blocked", |d| {
                        d.children(j["resolutions"].as_array().into_iter().flatten().filter_map(|r| {
                            let (how, label) = match r.as_str()? {
                                "newVersion" => ("newVersion", "New version"),
                                "keepBoth" => ("keepBoth", "Keep both"),
                                "restart" => ("restart", "Upload the changed file"),
                                "folder" => ("folder", "Another folder"),
                                _ => return None,
                            };
                            Some(button(t, (how, id as usize), label, Kind::Plain, true, cx.listener(move |this, _, _, cx| this.resolve_job(id, how, cx))))
                        })).child(button(t, ("retry", id as usize), "Try again", Kind::Plain, true, op("resume", cx)))
                    })
                    .when(!matches!(s.as_str(), "complete" | "canceled" | "failed" | "publishing"), |d| d.child(icon_button(t, ("cancel", id as usize), "close", format!("Cancel {name}"), op("cancel", cx)))))
                .into_any_element());
        }
        if live {
            body.push(div().text_color(t.text_2).text_size(px(12.)).child("Transfers go on when you close this window.").into_any_element());
        }
        body.push(self.limits(t, cx));
        self.page(t, "Transfers", actions, body)
    }

    fn limits(&self, t: Theme, cx: &mut Context<Self>) -> El {
        div().pt(px(12.)).flex().flex_col().gap(px(8.))
            .child(heading("Speed limits", 13.))
            .child(row().items_end()
                .child(div().w(px(220.)).child(self.field(t, "Most to send, in MB per second", &self.fields.send)))
                .child(div().w(px(220.)).child(self.field(t, "Most to receive, in MB per second", &self.fields.receive)))
                .child(button(t, "limits", "Set", Kind::Plain, true, cx.listener(|this, _, _, cx| this.set_limits(cx)))))
            .into_any_element()
    }

    fn trash_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let mut body: Vec<El> = Vec::new();
        if let Some(why) = &self.unread {
            body.push(div().text_color(t.text_2).child(why.clone()).into_any_element());
        } else if self.trash.is_empty() {
            body.push(empty(t, "The trash is empty", "What you move to the trash stays here for 30 days and can be restored.").into_any_element());
        }
        for (i, x) in self.trash.iter().enumerate() {
            let (id, name) = (text(x, "id").to_string(), text(x, "name").to_string());
            let left = x["daysLeft"].as_u64().unwrap_or(0);
            let note = format!("From {}, {}; {}", if text(x, "from") == "/" { "the top of the vault" } else { text(x, "from") }, ui::when(x["at"].as_i64().unwrap_or(0)),
                if left > 0 { format!("{} left", ui::plural(left as usize, "day")) } else { "past its 30 days".into() });
            let (id2, name2) = (id.clone(), name.clone());
            body.push(line(t)
                .child(icon(if is_folder(x) { "folder" } else { "file" }, t.text))
                .child(two(t, name.clone(), note))
                .when(self.can_write(), |d| d.child(button(t, ("restore", i), "Restore", Kind::Plain, true, cx.listener(move |this, _, _, cx| {
                    this.untrash(json!({"id": id}), name.clone(), cx)
                }))))
                .when(self.owner(), |d| d.child(button(t, ("purge", i), "Purge", Kind::Danger, self.online, cx.listener(move |this, _, _, cx| {
                    this.error.clear();
                    this.modal = Some(Modal::Purge { id: id2.clone(), name: name2.clone() });
                    cx.notify();
                }))))
                .into_any_element());
        }
        self.page(t, "Trash", vec![], body)
    }

    /// Brings an item back from the trash. A gone folder or a taken name
    /// asks the owner; the item never goes elsewhere without that.
    fn untrash(&mut self, params: Value, name: String, cx: &mut Context<Self>) {
        self.busy = true;
        self.ask(Self::view_change("untrashItem", params.clone()), cx, move |this, r, cx| {
            this.busy = false;
            match r {
                Ok(_) => {
                    this.refocus = this.modal.take().is_some();
                    this.load(cx);
                    this.say(format!("{name} is back."), cx);
                }
                Err(e) => match ipc::error_code(&e) {
                    Some(code) => {
                        this.error.clear();
                        let why = e.split_once(": ").map_or(e.as_str(), |x| x.1);
                        this.modal = Some(Modal::Restore { params, name, gone: code == "folderGone", why: ui::sentence(why) });
                    }
                    None if this.modal.is_some() => this.error = ui::sentence(&e),
                    None => this.say(ui::sentence(&e), cx),
                },
            }
        });
        cx.notify();
    }

    fn devices_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let mut body: Vec<El> = Vec::new();
        if !self.pairings.is_empty() {
            body.push(heading("Waiting for your approval", 13.).into_any_element());
            for (i, a) in self.pairings.iter().enumerate() {
                let (request, asks) = (text(a, "request").to_string(), can(text(a, "capabilities")));
                let r2 = request.clone();
                body.push(line(t)
                    .child(two(t, format!("A new device ({})", text(a, "platform")), format!("Asks to {asks}; the request ends {}", ui::when(a["expiresAt"].as_i64().unwrap_or(0)))))
                    .child(button(t, ("approve", i), "Enter its code", Kind::Primary, true, cx.listener(move |this, _, w, cx| {
                        this.error.clear();
                        this.fields.code.update(cx, |f, cx| f.set("", None, cx));
                        this.fields.label.update(cx, |f, cx| f.set("", None, cx));
                        this.modal = Some(Modal::Approve { request: request.clone(), asks: asks.clone() });
                        let f = this.fields.code.read(cx).focus_handle_of();
                        w.focus(&f, cx);
                        cx.notify();
                    })))
                    .child(button(t, ("reject", i), "Reject", Kind::Plain, true, cx.listener(move |this, _, _, cx| {
                        this.change(json!({"op": "reject", "request": r2}), "The request was rejected.", cx)
                    })))
                    .into_any_element());
            }
        }
        body.push(if self.pairings.is_empty() { div() } else { div().pt(px(18.)) }.child(heading("Devices of this vault", 13.)).into_any_element());
        if let Some(why) = &self.unread {
            body.push(div().text_color(t.text_2).child(why.clone()).into_any_element());
        }
        for (i, d) in self.devices.iter().enumerate() {
            let me = d["thisDevice"] == true;
            let current = text(d, "state") == "current";
            let id = text(d, "device").to_string();
            let label = d["label"].as_str().map_or(id.get(..8).unwrap_or("").to_string(), str::to_string);
            let seen = d["lastSeen"].as_i64().map_or("never".into(), ui::when);
            let shown = if me { format!("{label} (this computer)") } else { label.clone() };
            body.push(line(t)
                .child(two(t, shown, if current { format!("Can {}. Last seen {seen}", can(text(d, "capabilities"))) } else { "Removed".into() }))
                .when(current && !me && self.owner(), |x| x.child(button(t, ("revoke", i), "Remove", Kind::Danger, self.online, cx.listener(move |this, _, _, cx| {
                    this.error.clear();
                    this.modal = Some(Modal::Revoke { device: id.clone(), label: label.clone() });
                    cx.notify();
                }))))
                .into_any_element());
        }
        body.push(div().text_color(t.text_2).child(if self.owner() { "To add a device, open the drive on it and choose to join an existing vault." } else { "An owner device adds and removes devices." }).into_any_element());
        let refresh = button(t, "again", "Refresh", Kind::Plain, true, cx.listener(|this, _, _, cx| this.load_page(cx))).into_any_element();
        self.page(t, "Devices", vec![refresh], body)
    }

    fn storage_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
        let targets = self.coverage["targets"].as_array().cloned().unwrap_or_default();
        let mut body: Vec<El> = Vec::new();
        if targets.is_empty() {
            body.push(div().text_color(t.text_2).child("The service has not yet said where the vault is stored.").into_any_element());
        } else {
            let (mark, title, words) = copies(&targets);
            body.push(standing(t, 4, mark, title, words, vec![]));
            body.push(section("Where the vault is stored").into_any_element());
        }
        for x in &targets {
            let lag = x["lag"].as_u64().unwrap_or(0) as usize;
            let role = match text(x, "role") { "primary" => "main copy", "root" => "recovery root", _ => "second copy" };
            let mut note = if lag == 0 { format!("Holds everything up to revision {}", x["covered"]) } else { format!("{} behind", ui::plural(lag, "revision")) };
            if let Some(e) = x["lastError"].as_str() {
                note += &format!(". {e}");
            }
            if let Some(since) = x["failingSince"].as_i64() {
                note += &format!(". The service cannot reach it since {}", ui::when(since));
            }
            let c = &x["check"];
            let lost = c["lost"].as_u64().unwrap_or(0) as usize;
            if let Some(at) = c["at"].as_i64().filter(|_| c["checked"] != 0) {
                note += &format!(". Checked {}: ", ui::when(at));
                note += &match (lost, c["repaired"].as_u64().unwrap_or(0) as usize) {
                    (0, 0) => format!("{} intact", ui::plural(c["checked"].as_u64().unwrap_or(0) as usize, "object")),
                    (0, n) => format!("{} repaired", ui::plural(n, "damaged object")),
                    (n, _) => format!("{} missing or damaged, and no copy has them", ui::plural(n, "object")),
                };
            }
            let bad = lost > 0 || !x["failingSince"].is_null();
            body.push(line(t).child(two(t, format!("{} ({role})", text(x, "targetId")), note).when(bad, |d| d.text_color(t.failure))).into_any_element());
        }
        body.push(row().pt(px(18.)).child(div().flex_1().child(heading("Your own read paths", 13.)))
            .child(button(t, "check", if self.busy { "Checking…" } else { "Check now" }, Kind::Plain, !self.busy && !self.access.is_empty(), cx.listener(|this, _, _, cx| {
                this.busy = true;
                this.ask(json!({"op": "access-check"}), cx, |this, r, cx| {
                    this.busy = false;
                    match r {
                        Ok(v) => {
                            let bad = v["checks"].as_array().is_some_and(|c| c.iter().any(|c| c["lastCheck"]["passed"] != true));
                            this.say(if bad { "A check failed. The details are below." } else { "Every read path passed." }, cx);
                        }
                        Err(e) => this.say(ui::sentence(&e), cx),
                    }
                    this.load(cx);
                });
                cx.notify();
            })))
            .child(button(t, "add-access", "Add", Kind::Plain, true, cx.listener(|this, _, w, cx| {
                this.error.clear();
                this.modal = Some(Modal::AddAccess);
                let f = this.fields.source.read(cx).focus_handle_of();
                w.focus(&f, cx);
                cx.notify();
            }))).into_any_element());
        body.push(div().text_color(t.text_2).child("A read path reaches the storage without the service. This computer checks it every week; the service never learns about it. Only such a check makes a file independently recoverable.").into_any_element());
        for (i, a) in self.access.iter().enumerate() {
            let c = &a["lastCheck"];
            let name = text(a, "name").to_string();
            let (note, bad) = if c.is_null() { ("Not checked yet".to_string(), false) } else if c["passed"] == true {
                (format!("Passed {}: everything up to revision {}, {} objects read", ui::when(c["at"].as_i64().unwrap_or(0)), c["covered"], c["sampled"]), false)
            } else {
                (format!("Failed {}: {}", ui::when(c["at"].as_i64().unwrap_or(0)), c["problem"].as_str().unwrap_or("an object is missing or damaged")), true)
            };
            body.push(line(t).child(two(t, text(a, "source").to_string(), note).when(bad, |d| d.text_color(t.failure)))
                .child(button(t, ("drop-access", i), "Remove", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.change(json!({"op": "access-remove", "name": name}), "Removed.", cx))))
                .into_any_element());
        }
        if self.owner() {
            body.push(row().pt(px(18.)).child(div().flex_1().child(heading("Deletion plans", 13.)))
                .child(button(t, "plan", "Plan a cleanup", Kind::Plain, self.online && !self.busy, cx.listener(|this, _, _, cx| {
                    this.ask(json!({"op": "gc-plan", "expireTrash": true}), cx, |this, r, cx| {
                        match r {
                            Ok(v) if v["plan"].is_null() => this.say("Nothing to delete.", cx),
                            Ok(_) => this.say("The plan is signed. It runs after the waiting period.", cx),
                            Err(e) => this.say(ui::sentence(&e), cx),
                        }
                        this.load_page(cx);
                    });
                }))).into_any_element());
            body.push(div().text_color(t.text_2).child("A cleanup purges what was in the trash for 30 days, and deletes the data of purged files after a waiting period.").into_any_element());
            if let Some(why) = &self.unread {
                body.push(div().child(why.clone()).into_any_element());
            } else if self.plans["plans"].as_array().is_none_or(|p| p.is_empty()) {
                body.push(div().child("Nothing is planned for deletion.").into_any_element());
            }
            if let Some(h) = self.plans["halted"].as_str() {
                body.push(div().text_color(t.pending).child(ui::sentence(h)).into_any_element());
            }
            for (i, p) in self.plans["plans"].as_array().into_iter().flatten().enumerate() {
                let n = p["report"]["delete"].as_array().map_or(0, Vec::len);
                let s = text(p, "state");
                let id = text(p, "planId").to_string();
                body.push(line(t).child(two(t, format!("{}, {} ({s})", ui::plural(n, "object"), ui::size(p["report"]["bytes"].as_u64().unwrap_or(0))),
                    if s == "pending" { format!("Runs {}", ui::when(p["executeAfter"].as_i64().unwrap_or(0))) } else { text(p, "reason").into() }))
                    .when(matches!(s, "pending" | "stale"), |d| d.child(button(t, ("plan", i), "Cancel", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.change(json!({"op": "gc-cancel", "plan": id}), "The plan was canceled.", cx)))))
                    .into_any_element());
            }
        }
        self.page(t, "Storage and copies", vec![], body)
    }

    fn test_kit(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Test this kit".into()),
        });
        cx.spawn(async move |this, cx| {
            let r = chosen.await;
            this.update(cx, |this, cx| match r {
                Ok(Ok(Some(p))) => this.with_kit(json!({"op": "test-kit", "path": p[0]}), Done::Say("The kit works: it restored a test file from storage.".into()), cx),
                Ok(Err(e)) => this.say(format!("The file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// The same key in a new file beside the old one, with the present
    /// storage locations.
    fn renew_kit(&mut self, cx: &mut Context<Self>) {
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
                    this.with_kit(json!({"op": "refresh-kit", "path": p[0], "out": out}), Done::Say(done), cx)
                }
                Ok(Err(e)) => this.say(format!("The file dialog did not open: {e}"), cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn name_vault(&mut self, cx: &mut Context<Self>) {
        let name = self.fields.vault.read(cx).text().trim().to_string();
        if !name.is_empty() && name != text(&self.vault, "name") {
            self.change(Self::view_change("nameVault", json!({"name": name})), "The vault has its new name on every device.", cx)
        }
    }

    fn settings_page(&self, t: Theme, cx: &mut Context<Self>) -> El {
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
                    this.error.clear();
                    this.modal = Some(Modal::Leave { to: None });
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
        self.page(t, "Settings", vec![], body)
    }

    fn dialog(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let modal = self.modal.as_ref()?;
        let cancel = |label: &'static str, cx: &mut Context<Self>| button(t, "modal-cancel", label, Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx))).into_any_element();
        let p = |s: String| div().child(s).into_any_element();
        let dim = |s: &str| div().text_color(t.text_2).child(s.to_string()).into_any_element();
        let busy = self.busy;
        let (title, body, buttons): (String, Vec<El>, Vec<El>) = match modal {
            Modal::NewFolder | Modal::Rename { .. } => {
                let new = matches!(modal, Modal::NewFolder);
                (if new { "New folder" } else { "Rename" }.into(), vec![self.fields.name.clone().into_any_element()],
                 vec![cancel("Cancel", cx), button(t, "modal-ok", if new { "Create" } else { "Rename" }, Kind::Primary, !busy, cx.listener(|this, _, w, cx| this.confirm_name(w, cx))).into_any_element()])
            }
            Modal::Move { ids, folders } => (
                format!("Move {}", ui::plural(ids.len(), "item")),
                vec![div().id("folders").max_h(px(320.)).overflow_y_scroll().flex().flex_col().children(folders.iter().enumerate().map(|(i, f)| {
                    let (to, ids) = (text(f, "id").to_string(), ids.clone());
                    nav(t, ("to", i), format!("Move to {}", text(f, "name")), false)
                        .pl(px(8. + 14. * f["depth"].as_f64().unwrap_or(0.) as f32))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.move_to(ids.clone(), to.clone(), cx)
                        }))
                        .child(icon("folder", t.text)).child(text(f, "name").to_string())
                })).into_any_element()],
                vec![cancel("Cancel", cx)],
            ),
            Modal::Versions { id, name, list } => (
                format!("Versions of {name}"),
                list.iter().enumerate().map(|(i, v)| {
                    let req = Self::view_change("restoreItemVersion", json!({"id": id, "version": v["version"]}));
                    let rev = v["revision"].as_u64().unwrap_or(0);
                    line(t).child(two(t, ui::when(v["at"].as_i64().unwrap_or(0)), format!("Revision {rev} from {}{}", text(v, "device"),
                        if v["purged"] == true { ", purged".into() } else { v["size"].as_u64().map(|n| format!(", {}", ui::size(n))).unwrap_or_default() })))
                        .when(v["current"] == true, |d| d.child(div().font_weight(FontWeight::SEMIBOLD).child("Current")))
                        .when(v["current"] != true && v["purged"] != true && self.can_write(), |d| d.child(button(t, ("version", i), "Make current", Kind::Plain, !busy, cx.listener(move |this, _, _, cx| {
                            this.change(req.clone(), format!("The version of revision {rev} is current again. The history is kept."), cx)
                        }))))
                        .into_any_element()
                }).collect(),
                vec![cancel("Close", cx)],
            ),
            Modal::Clashes { list, all } => {
                let c = &list[0];
                let more = list.len() - 1;
                let all = *all;
                let pick = |id: &'static str, label: &'static str, how: &'static str, cx: &mut Context<Self>| button(t, id, label, Kind::Plain, true, cx.listener(move |this, _, _, cx| this.resolve_clash(how, cx))).into_any_element();
                let mut buttons = vec![pick("skip", "Skip", "skip", cx), pick("both", "Keep both", "keepBoth", cx)];
                if !c.folder {
                    buttons.push(pick("version", "Add as new version", "newVersion", cx));
                }
                (if c.same { "This name is taken" } else { "These names look alike" }.into(), vec![
                    facts(t, vec![("In the vault", c.existing.clone()), ("Incoming", c.path.display().to_string())]).into_any_element(),
                    dim(if c.same { "The names are the same." } else { "The names differ only in case or in how accents are written." }),
                    div().when(more > 0, |d| d.child(button(t, "all", format!("{} Do the same for {}", if all { "☑" } else { "☐" }, ui::plural(more, "more collision")), Kind::Quiet, true, cx.listener(|this, _, _, cx| {
                        if let Some(Modal::Clashes { all, .. }) = &mut this.modal { *all = !*all }
                        cx.notify();
                    })))).into_any_element(),
                ], buttons)
            }
            Modal::Purge { id, name } => {
                let id = id.clone();
                let done = format!("{name} was purged.");
                (format!("Purge {name}?"), vec![
                    p("This removes the item with everything in it and every version. It cannot be undone.".into()),
                    dim("The encrypted data is deleted later through a signed deletion plan. Independent backups keep their copies until their own retention ends."),
                ], vec![cancel("Keep it", cx), button(t, "modal-ok", if busy { "Purging" } else { "Purge for good" }, Kind::Danger, !busy, cx.listener(move |this, _, _, cx| {
                    this.change(Self::view_change("purgeItem", json!({"id": id})), done.clone(), cx)
                })).into_any_element()])
            }
            Modal::Approve { request, asks } => {
                let request = request.clone();
                ("Approve a new device".into(), vec![
                    p("Look at the new device and type or paste the code that it shows. Never use a code that someone sent you. If you did not start this yourself, reject the request.".into()),
                    self.field(t, "Code on the new device", &self.fields.code),
                    self.field(t, "Name for the device", &self.fields.label),
                    dim(&format!("It will be able to {asks}. It can never approve devices or purge files.")),
                ], vec![cancel("Cancel", cx), button(t, "modal-ok", if busy { "Approving" } else { "Approve" }, Kind::Primary, !busy, cx.listener(move |this, _, _, cx| {
                    let (code, label) = (this.fields.code.read(cx).text(), this.fields.label.read(cx).text().trim().to_string());
                    if label.is_empty() {
                        this.error = "Give the device a name.".into();
                        return cx.notify();
                    }
                    let done = format!("{label} may now open this vault.");
                    this.error.clear();
                    this.change(json!({"op": "approve", "request": request, "code": code, "label": label}), done, cx)
                })).into_any_element()])
            }
            Modal::Revoke { device, label } => {
                let device = device.clone();
                let done = format!("{label} was removed.");
                (format!("Remove {label}?"), vec![
                    p("The service refuses the device from now on, and previews that it made are no longer shown.".into()),
                    dim("It keeps what it already downloaded. If it was stolen while unlocked, assume that its owner could read what the vault held until now."),
                ], vec![cancel("Keep it", cx), button(t, "modal-ok", if busy { "Removing" } else { "Remove" }, Kind::Danger, !busy, cx.listener(move |this, _, _, cx| {
                    this.change(json!({"op": "revoke", "device": device}), done.clone(), cx)
                })).into_any_element()])
            }
            Modal::AddAccess => ("Add a read path".into(), vec![
                self.field(t, "A folder with a copy of the storage, or a bucket", &self.fields.source),
                self.field(t, "Storage endpoint, for a bucket", &self.fields.endpoint),
                dim("For a bucket, add it with the command drive access add, which copies read-only credentials from your credential file. A folder needs none."),
            ], vec![cancel("Cancel", cx), button(t, "modal-ok", "Add", Kind::Primary, !busy, cx.listener(|this, _, _, cx| {
                let source = this.fields.source.read(cx).text().trim().to_string();
                if source.starts_with("s3://") {
                    this.error = "Add a bucket with the command: drive access add NAME --source s3://... --endpoint ... --profile ...".into();
                    return cx.notify();
                }
                this.error.clear();
                this.change(json!({"op": "access-add", "name": source, "source": source}), "Added. Check it now to use it as evidence.", cx)
            })).into_any_element()]),
            Modal::Leave { to } => {
                let waiting = self.jobs.iter().filter(|j| !matches!(text(j, "state"), "complete" | "canceled" | "failed")).count();
                let (title, go, target) = match to {
                    None => ("Use a different server?".to_string(), "Set this vault aside", Value::Null),
                    Some(v) => (format!("Go back to {}?", browse::kept_words(v).0), "Switch", v["id"].clone()),
                };
                (title, vec![
                    p("This vault is locked and set aside on this computer with its keys. Nothing is deleted, here or on the server, and you can go back to it under Settings.".into()),
                    p(match waiting {
                        0 => "No transfer is running.".into(),
                        n => format!("{} here and go on when you come back.", if n == 1 { "1 transfer stops".into() } else { format!("{n} transfers stop") }),
                    }),
                    dim("To open this vault again you need its unlock passphrase, so make sure that you know it."),
                ], vec![cancel("Stay here", cx), button(t, "modal-ok", go, Kind::Primary, !busy, cx.listener(move |this, _, _, cx| this.switch(target.clone(), cx))).into_any_element()])
            }
            Modal::Prove { kit } => {
                let kit = kit.clone();
                ("Open the kit that you saved".into(), vec![
                    p(format!("The recovery kit is at {}.", kit.display())),
                    p("Open it again from there. It must restore a test file from storage by itself before you rely on it.".into()),
                    dim("You can do this later under Settings. Until then the vault says that its kit is not tested."),
                ], vec![cancel("Later", cx), button(t, "modal-ok", if busy { "Testing" } else { "Open the kit" }, Kind::Primary, !busy, cx.listener(move |this, _, _, cx| this.prove_kit(kit.clone(), cx))).into_any_element()])
            }
            Modal::KitPass { .. } => ("This kit has a passphrase".into(), vec![
                self.field(t, "Passphrase of the kit", &self.fields.kit),
            ], vec![cancel("Cancel", cx), button(t, "modal-ok", if busy { "Opening" } else { "Open the kit" }, Kind::Primary, !busy, cx.listener(|this, _, _, cx| this.confirm_kit(cx))).into_any_element()]),
            Modal::Restore { params, name, gone, why } => {
                let mut params = params.clone();
                let name = name.clone();
                let label = if *gone {
                    params["folder"] = self.vault["root"].clone();
                    "Restore to the top of the vault"
                } else {
                    params["keepBoth"] = json!(true);
                    "Keep both"
                };
                (if *gone { "Its folder is gone" } else { "This name is taken" }.into(), vec![p(why.clone())],
                 vec![cancel("Leave it in the trash", cx), button(t, "modal-ok", label, Kind::Primary, !busy, cx.listener(move |this, _, _, cx| this.untrash(params.clone(), name.clone(), cx))).into_any_element()])
            }
            Modal::Note { title, lines } => (title.clone(), lines.iter().map(|l| p(l.clone())).collect(), vec![cancel("Close", cx)]),
        };
        Some(
            div().id("backdrop").occlude().absolute().inset_0().bg(gpui::black().opacity(0.4)).flex().items_center().justify_center()
                .child(
                    div().id("dialog").role(Role::Dialog).aria_label(title.clone()).occlude().w(px(500.)).max_h(gpui::relative(0.9)).p(px(20.)).flex().flex_col().gap(px(12.)).rounded(px(10.)).border_1().border_color(t.border).bg(t.surface).shadow_lg()
                        .child(heading(&title, 15.))
                        .children(body)
                        .when(!self.error.is_empty(), |d| d.child(div().id("modal-error").role(Role::Alert).aria_label(self.error.clone()).text_color(t.failure).child(self.error.clone())))
                        .child(div().flex().justify_end().gap(px(8.)).children(buttons)),
                )
                .into_any_element(),
        )
    }

    fn banner(&self, t: Theme, cx: &mut Context<Self>) -> Option<El> {
        let failing = self.access.iter().find(|a| a["lastCheck"]["passed"] == false);
        let ended = !self.online && self.status["account"]["signedIn"] != true;
        let service = text(&self.status, "service").to_string();
        let (color, words) = if let Some(w) = self.status["securityWarning"].as_str() {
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
            .when(ended, |d| d.child(button(t, "sign-in-again", "Sign in", Kind::Plain, true, cx.listener(move |this, _, _, cx| this.sign_in(service.clone(), cx)))))
            .into_any_element())
    }
}

/// The state of a job in words.
fn job_word(state: &str) -> String {
    match state {
        "waitingForNetwork" => "Waiting for network".into(),
        "blocked" => "Needs you".into(),
        other => ui::sentence(other),
    }
}

/// The capabilities in words.
fn can(list: &str) -> String {
    list.split(',').map(|c| match c {
        "contribute" => "add and change files", "manage" => "own the vault", "derive" => "make previews", "verify" => "verify files", other => other,
    }).collect::<Vec<_>>().join(", ")
}

fn row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap(px(8.))
}

fn columns() -> gpui::Div {
    div().flex().items_center().gap(px(12.)).px(px(16.)).flex_none()
}

fn bar(t: Theme) -> gpui::Div {
    div().h(px(44.)).flex_none().flex().items_center().gap(px(8.)).px(px(16.)).bg(t.surface).border_b_1().border_color(t.border)
}

fn line(t: Theme) -> gpui::Div {
    div().flex().items_center().gap(px(12.)).min_h(px(40.)).py(px(8.)).border_b_1().border_color(t.border)
}

fn two(t: Theme, first: String, second: String) -> gpui::Div {
    div().flex_1().min_w(px(0.)).flex().flex_col().child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(first)).child(div().text_size(px(12.)).text_color(t.text_2).child(second))
}

/// A heading with room above it, so that sections stand apart.
fn section(s: &str) -> gpui::Div {
    div().pt(px(18.)).child(heading(s, 13.))
}

fn heading(s: &str, px_size: f32) -> impl IntoElement {
    div().id(SharedString::from(format!("h-{s}"))).role(Role::Heading).aria_label(s.to_string()).text_size(px(px_size)).font_weight(FontWeight::SEMIBOLD).child(s.to_string())
}

/// Why nothing is here, and what fills it.
fn empty(t: Theme, title: &str, words: &str) -> gpui::Div {
    div().flex_1().flex().flex_col().items_center().justify_center().gap(px(8.)).py(px(48.))
        .child(heading(title, 15.))
        .child(div().max_w(px(380.)).text_center().text_color(t.text_2).child(words.to_string()))
}

/// The one fact that a surface about safety opens with, beside the mark of
/// its flag.
fn standing(t: Theme, flag: usize, mark: Mark, title: String, words: String, actions: Vec<El>) -> El {
    let tone = match mark { Mark::Failed => Some(t.failure), Mark::Pending => Some(t.pending), _ => None };
    div().p(px(16.)).flex().items_center().gap(px(14.)).rounded(px(6.)).border_1()
        .border_color(tone.map_or(t.border, |c| c.opacity(0.4)))
        .bg(tone.map_or(t.surface, |c| c.opacity(0.07)))
        .child(div().h_full().flex_none().child(ui::glyph(t, flag, mark, true, 20.)))
        .child(div().flex_1().min_w(px(0.)).flex().flex_col().gap(px(2.))
            .child(div().when_some(tone, |d, c| d.text_color(c)).child(heading(&title, 15.)))
            .child(div().text_color(t.text_2).child(words)))
        .children(actions)
        .into_any_element()
}

/// What the owner has to know first about the copies: a problem before a
/// count, and the count is what the service says.
fn copies(all: &[Value]) -> (Mark, String, String) {
    let lag = |x: &Value| x["lag"].as_u64().unwrap_or(0);
    let lost = |x: &&Value| x["check"]["lost"].as_u64().unwrap_or(0) > 0;
    let away = |x: &&Value| !x["failingSince"].is_null() || !x["lastError"].is_null();
    if let Some(x) = all.iter().find(lost) {
        return (Mark::Failed, format!("{} misses data that no copy has", text(x, "targetId")), "Keep every device that still has the files. The details are below.".into());
    }
    if let Some(x) = all.iter().find(away) {
        return (Mark::Failed, format!("{} cannot be reached", text(x, "targetId")), "Copying goes on by itself when it answers.".into());
    }
    if all.len() == 1 {
        return (Mark::Pending, "There is only one copy".into(), "If this storage is lost, the files are lost with it. Add a second storage target in the configuration of the service.".into());
    }
    if let Some(x) = all.iter().find(|x| lag(x) > 0) {
        return (Mark::Pending, format!("{} is catching up", text(x, "targetId")), format!("{} are still to be copied.", ui::plural(lag(x) as usize, "revision")));
    }
    (Mark::Filled, format!("{} places hold the whole vault", all.len()), "This is what the service says. Your own read paths below check it without the service.".into())
}

fn state(t: Theme, s: &str) -> gpui::Div {
    div().flex_1().flex().items_center().justify_center().text_color(t.text_2).child(s.to_string())
}

fn facts(t: Theme, list: Vec<(&'static str, String)>) -> gpui::Div {
    div().flex().flex_col().gap(px(4.)).children(list.into_iter().map(|(k, v)| {
        div().flex().gap(px(12.)).child(div().w(px(110.)).flex_none().text_color(t.text_2).child(k)).child(div().flex_1().min_w(px(0.)).child(v))
    }))
}

fn nav(t: Theme, id: impl Into<gpui::ElementId>, label: String, on: bool) -> gpui::Stateful<gpui::Div> {
    div().id(id).role(Role::Button).aria_label(label).tab_index(0).flex().flex_none().items_center().gap(px(8.)).h(px(28.)).px(px(8.)).rounded(px(6.)).border_1().border_color(gpui::transparent_black()).cursor_pointer()
        .when(on, |d| d.bg(t.selected()))
        .when(!on, |d| d.hover(move |s| s.bg(t.hover())))
        .focus_visible(move |s| ui::ring(s, t.accent))
}

impl Render for Drive {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::of(window.appearance());
        let open = self.phase == Phase::Open;
        if std::mem::take(&mut self.refocus) {
            let to = if open && self.view == View::Files { &self.list } else { &self.root };
            window.focus(&to.clone(), cx);
        } else if window.focused(cx).is_none() {
            window.focus(&self.root.clone(), cx);
        }
        let body: El = if open {
            let view = match self.view {
                View::Files => {
                    let files = self.files(t, window, cx);
                    div().flex_1().min_w(px(0.)).h_full().flex().flex_col()
                        .child(self.toolbar(t, cx))
                        .child(div().relative().flex_1().min_h(px(0.)).flex().child(files).when(self.panel, |d| d.child(self.side(t, self.narrow(window), cx))))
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
            .on_action(cx.listener(|_, _: &NextField, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &PreviousField, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                if this.phase == Phase::Open {
                    let f = this.fields.search.read(cx).focus_handle_of();
                    window.focus(&f, cx);
                }
            }))
            .on_action(cx.listener(Self::cancel))
            .child(body)
            .children(self.dialog(t, cx))
            .children(self.menu_view(t, window, cx))
            .when(!self.toast.is_empty(), |d| {
                d.child(div().absolute().bottom(px(18.)).left(px(if open { 240. } else { 0. })).right_0().flex().justify_center().child(
                    div().id("toast").role(Role::Status).aria_label(self.toast.clone()).px(px(14.)).py(px(9.)).max_w(px(560.)).rounded(px(6.)).bg(t.text).text_color(t.background).shadow_lg().flex().items_center().gap(px(12.)).child(self.toast.clone())
                        .when_some(self.undo.clone(), |d, undo| d.child(
                            button(t, "undo", "Undo", Kind::Plain, true, cx.listener(move |this, _, _, cx| {
                                this.toast.clear();
                                this.undo = None;
                                this.change(undo.clone(), "", cx);
                            })).text_color(t.text)))))
            })
    }
}
