//! What a desktop session gives a window: a message bus with the file
//! dialogs of the portal, a browser, and drops from a file manager.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

/// A session bus of the test alone.
pub struct Bus {
    child: Child,
    pub address: String,
}

impl Bus {
    pub fn start() -> Self {
        // As the bus of a session, but it starts no programs by itself: some
        // systems have a keyring that comes when somebody asks for one.
        let config = tempfile::NamedTempFile::new().unwrap();
        let text = "<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>\
                    <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
                    <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>";
        std::fs::write(config.path(), text).unwrap();
        let mut child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.path().display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Self {
            child,
            address: address.trim().into(),
        }
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A dialog that the window opened: its kind, title and options.
#[derive(Clone, Debug)]
pub struct Asked {
    pub save: bool,
    pub folders: bool,
    pub multiple: bool,
    pub name: Option<String>,
}

#[derive(Default)]
struct Script {
    /// The next answers; an empty one is Cancel.
    answers: VecDeque<Vec<PathBuf>>,
    asked: Vec<Asked>,
    /// How many answers the window was sent.
    answered: usize,
}

struct Chooser(Arc<Mutex<Script>>);

impl Chooser {
    async fn answer(
        &self,
        header: zbus::message::Header<'_>,
        bus: &zbus::Connection,
        options: &HashMap<String, OwnedValue>,
        save: bool,
    ) -> OwnedObjectPath {
        let flag = |k: &str| matches!(options.get(k).map(|v| &**v), Some(Value::Bool(true)));
        let words = |k: &str| match options.get(k).map(|v| &**v) {
            Some(Value::Str(s)) => Some(s.to_string()),
            _ => None,
        };
        let picked = {
            let mut s = self.0.lock().unwrap();
            s.asked.push(Asked {
                save,
                folders: flag("directory"),
                multiple: flag("multiple"),
                name: words("current_name"),
            });
            s.answers.pop_front().unwrap_or_default()
        };
        let sender = header.sender().unwrap().as_str();
        let path = format!(
            "/org/freedesktop/portal/desktop/request/{}/{}",
            sender.trim_start_matches(':').replace('.', "_"),
            words("handle_token").unwrap()
        );
        let path = OwnedObjectPath::try_from(path).unwrap();
        let (bus, to, at) = (bus.clone(), sender.to_string(), path.clone());
        let script = self.0.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            let uris: Vec<String> = picked.iter().map(|p| uri(p)).collect();
            let code = u32::from(uris.is_empty());
            let results = HashMap::from([("uris", Value::from(uris))]);
            zbus::blocking::Connection::from(bus)
                .emit_signal(
                    Some(to.as_str()),
                    &at,
                    "org.freedesktop.portal.Request",
                    "Response",
                    &(code, results),
                )
                .unwrap();
            script.lock().unwrap().answered += 1;
        });
        path
    }
}

#[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
impl Chooser {
    async fn open_file(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] bus: &zbus::Connection,
        _parent: &str,
        _title: &str,
        options: HashMap<String, OwnedValue>,
    ) -> OwnedObjectPath {
        self.answer(header, bus, &options, false).await
    }

    async fn save_file(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] bus: &zbus::Connection,
        _parent: &str,
        _title: &str,
        options: HashMap<String, OwnedValue>,
    ) -> OwnedObjectPath {
        self.answer(header, bus, &options, true).await
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        4
    }
}

/// The file manager, which notes what it is asked to select.
struct Manager(Arc<Mutex<Vec<String>>>);

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl Manager {
    async fn show_items(&self, uris: Vec<String>, _startup_id: &str) {
        self.0.lock().unwrap().extend(uris);
    }
}

/// The file dialogs, with a person who picks what the test says, and the
/// file manager.
pub struct Portal {
    script: Arc<Mutex<Script>>,
    shown: Arc<Mutex<Vec<String>>>,
    _bus: zbus::blocking::Connection,
}

impl Portal {
    pub fn start(bus: &Bus) -> Self {
        let script = Arc::new(Mutex::new(Script::default()));
        let shown = Arc::new(Mutex::new(Vec::new()));
        let connection = zbus::blocking::connection::Builder::address(bus.address.as_str())
            .unwrap()
            .name("org.freedesktop.portal.Desktop")
            .unwrap()
            .name("org.freedesktop.FileManager1")
            .unwrap()
            .serve_at("/org/freedesktop/FileManager1", Manager(shown.clone()))
            .unwrap()
            .serve_at("/org/freedesktop/portal/desktop", Chooser(script.clone()))
            .unwrap()
            .build()
            .unwrap();
        Self {
            script,
            shown,
            _bus: connection,
        }
    }

    /// The person picks these in the next dialog; nothing is Cancel.
    pub fn pick(&self, paths: &[&Path]) {
        let paths = paths.iter().map(|p| p.to_path_buf()).collect();
        self.script.lock().unwrap().answers.push_back(paths);
    }

    /// The addresses that the file manager was asked to select.
    pub fn shown(&self) -> Vec<String> {
        self.shown.lock().unwrap().clone()
    }

    /// Waits for the next dialog that the window opens, and until the
    /// person answered it.
    pub fn asked(&self, seen: &mut usize) -> Asked {
        super::until("the answer to a file dialog", || {
            self.script.lock().unwrap().answered > *seen
        });
        *seen += 1;
        self.script.lock().unwrap().asked[*seen - 1].clone()
    }
}

fn uri(p: &Path) -> String {
    let mut out = String::from("file://");
    for b in p.to_str().unwrap().bytes() {
        match b {
            b'/' | b'-' | b'_' | b'.' | b'~' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => {
                out.push(b as char)
            }
            _ => out += &format!("%{b:02X}"),
        }
    }
    out
}

/// Drops files on the window at a place of the screen, as a file manager
/// on X11 does (XDND version 5).
pub fn drop_files(display: &str, at: (i16, i16), files: &[&Path]) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::*;
    use x11rb::protocol::Event;
    use x11rb::wrapper::ConnectionExt as _;
    use x11rb::CURRENT_TIME;

    let (c, n) = x11rb::connect(Some(display)).unwrap();
    let screen = &c.setup().roots[n];
    let atom = |name: &str| {
        c.intern_atom(false, name.as_bytes())
            .unwrap()
            .reply()
            .unwrap()
            .atom
    };
    let me = c.generate_id().unwrap();
    c.create_window(
        0,
        me,
        screen.root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    // The window below that place that takes drops.
    let aware = atom("XdndAware");
    let mut to = screen.root;
    c.warp_pointer(x11rb::NONE, screen.root, 0, 0, 0, 0, at.0, at.1)
        .unwrap();
    loop {
        to = c.query_pointer(to).unwrap().reply().unwrap().child;
        assert_ne!(to, x11rb::NONE, "no window takes drops there");
        let p = c
            .get_property(false, to, aware, AtomEnum::ANY, 0, 1)
            .unwrap();
        if p.reply().unwrap().value_len > 0 {
            break;
        }
    }
    let (selection, list) = (atom("XdndSelection"), atom("text/uri-list"));
    c.set_selection_owner(me, selection, CURRENT_TIME).unwrap();
    let send = |kind: &str, data: [u32; 5]| {
        let e = ClientMessageEvent::new(32, to, atom(kind), data);
        c.send_event(false, to, EventMask::NO_EVENT, e).unwrap();
        c.flush().unwrap();
    };
    let copy = atom("XdndActionCopy");
    let place = (at.0 as u32) << 16 | at.1 as u32;
    let text: String = files.iter().map(|f| uri(f) + "\r\n").collect();
    send("XdndEnter", [me, 5 << 24, list, 0, 0]);
    send("XdndPosition", [me, 0, place, CURRENT_TIME, copy]);
    let end = Instant::now() + Duration::from_secs(10);
    let (mut given, mut dropped) = (false, false);
    let (status, finished) = (atom("XdndStatus"), atom("XdndFinished"));
    loop {
        assert!(Instant::now() < end, "the window did not take the drop");
        match c.poll_for_event().unwrap() {
            Some(Event::SelectionRequest(r)) => {
                c.change_property8(
                    PropMode::REPLACE,
                    r.requestor,
                    r.property,
                    list,
                    text.as_bytes(),
                )
                .unwrap();
                let e = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: r.time,
                    requestor: r.requestor,
                    selection: r.selection,
                    target: r.target,
                    property: r.property,
                };
                c.send_event(false, r.requestor, EventMask::NO_EVENT, e)
                    .unwrap();
                c.flush().unwrap();
                given = true;
                // A person takes this long, in which the window shows them.
                super::lasts(Duration::from_millis(300));
                // The pointer moves on over the window, then lets go.
                send("XdndPosition", [me, 0, place, CURRENT_TIME, copy]);
            }
            Some(Event::ClientMessage(m)) if m.type_ == status && given && !dropped => {
                super::lasts(Duration::from_millis(300));
                send("XdndDrop", [me, 0, CURRENT_TIME, 0, 0]);
                dropped = true;
            }
            Some(Event::ClientMessage(m)) if m.type_ == finished => return,
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// The keyring of a session, with its own folder. `DRIVE_TEST_KEYRING`
/// names the program, gnome-keyring-daemon.
pub struct Keyring(Child);

impl Keyring {
    pub fn program() -> Option<String> {
        std::env::var("DRIVE_TEST_KEYRING").ok()
    }

    /// `open` gives it the password of the person who signed in.
    pub fn start(program: &str, bus: &Bus, home: &Path, open: bool) -> Self {
        use std::io::Write;
        use std::os::unix::fs::DirBuilderExt;
        let run = home.join("keyring-run");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&run)
            .unwrap();
        let mut c = Command::new(program);
        c.args(["--foreground", "--components=secrets"]);
        if open {
            c.arg("--unlock");
        }
        let mut child = c
            .env("HOME", home)
            .env("XDG_RUNTIME_DIR", &run)
            .env_remove("XDG_DATA_HOME")
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        if open {
            stdin.write_all(b"the login password").unwrap();
        }
        drop(stdin);
        // It is there when it owns its name.
        let c = zbus::blocking::connection::Builder::address(bus.address.as_str())
            .unwrap()
            .build()
            .unwrap();
        let dbus = zbus::blocking::fdo::DBusProxy::new(&c).unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while !dbus
            .name_has_owner("org.freedesktop.secrets".try_into().unwrap())
            .unwrap()
        {
            assert!(Instant::now() < end, "the keyring did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        // It makes the keyring of the person only after that.
        let has_default = || {
            let name = "org.freedesktop.secrets";
            let interface = Some("org.freedesktop.Secret.Service");
            let r = c.call_method(
                Some(name),
                "/org/freedesktop/secrets",
                interface,
                "ReadAlias",
                &"default",
            );
            r.is_ok_and(|m| {
                let path = m.body().deserialize::<zbus::zvariant::OwnedObjectPath>();
                path.is_ok_and(|p| p.as_str() != "/")
            })
        };
        while open && !has_default() {
            assert!(Instant::now() < end, "the keyring did not open");
            std::thread::sleep(Duration::from_millis(50));
        }
        Self(child)
    }
}

impl Drop for Keyring {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A notice that the desktop session shows: its number, title and text.
pub type Notice = (u32, String, String);

struct Shown(Arc<Mutex<Vec<Notice>>>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Shown {
    #[allow(clippy::too_many_arguments)] // The arguments of the interface.
    fn notify(
        &self,
        _app: &str,
        _replaces: u32,
        _icon: &str,
        summary: &str,
        body: &str,
        _actions: Vec<String>,
        _hints: HashMap<String, OwnedValue>,
        _timeout: i32,
    ) -> u32 {
        let mut all = self.0.lock().unwrap();
        let id = all.len() as u32 + 1;
        all.push((id, summary.into(), body.into()));
        id
    }
}

/// The notices of a session, with a person who can click them.
pub struct Notices {
    shown: Arc<Mutex<Vec<Notice>>>,
    bus: zbus::blocking::Connection,
}

impl Notices {
    pub fn start(bus: &Bus) -> Self {
        let shown = Arc::new(Mutex::new(Vec::new()));
        let bus = zbus::blocking::connection::Builder::address(bus.address.as_str())
            .unwrap()
            .name("org.freedesktop.Notifications")
            .unwrap()
            .serve_at("/org/freedesktop/Notifications", Shown(shown.clone()))
            .unwrap()
            .build()
            .unwrap();
        Self { shown, bus }
    }

    pub fn all(&self) -> Vec<Notice> {
        self.shown.lock().unwrap().clone()
    }

    pub fn click(&self, id: u32) {
        self.bus
            .emit_signal(
                None::<&str>,
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "ActionInvoked",
                &(id, "default"),
            )
            .unwrap();
    }
}
