//! A window on a virtual display, driven with the keyboard and the mouse.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Screen {
    pub display: String,
    x: Child,
    window: Child,
    more: Vec<Child>,
    tool: String,
    size: (u32, u32),
    /// Where the controls of the window on top are, as it says itself.
    map: PathBuf,
}

/// A control that the window shows: its middle on the screen.
#[derive(Clone, Debug)]
pub struct Control {
    pub label: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// It answers a press now.
    pub on: bool,
}

/// The size of the screen, and of the window that fills it: DESK_SIZE, as
/// in 1500x900. The tests press controls by name, so that any size will do.
fn screen_size() -> (u32, u32) {
    std::env::var("DESK_SIZE")
        .ok()
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((1280, 800))
}

impl Drop for Screen {
    fn drop(&mut self) {
        // What a test saw when it failed.
        if std::thread::panicking() {
            self.save(&format!("failed{}", self.display.replace(':', "-")));
        }
        for c in self.more.iter_mut().chain([&mut self.window, &mut self.x]) {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Screen {
    pub fn open(bin: &str, tool: &str, home: &Path) -> Self {
        Self::open_with(bin, tool, home, &[])
    }

    pub fn open_with(bin: &str, tool: &str, home: &Path, envs: &[(&str, &str)]) -> Self {
        // The process number keeps displays of parallel tests apart.
        let display = {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            format!(":{}", 200 + (std::process::id() * 4 + n) % 7000)
        };
        let size = screen_size();
        let (w, h) = size;
        let map = home.join("window.map");
        let _ = fs::remove_file(&map);
        let x = Command::new("Xvfb")
            .args([&display, "-screen", "0", &format!("{w}x{h}x24")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        until("the display", || x11rb::connect(Some(&display)).is_ok());
        let log = fs::File::create(home.join("window.log")).unwrap();
        let window = std::os::unix::process::CommandExt::process_group(&mut Command::new(bin), 0)
            .env("DISPLAY", &display)
            .env_remove("WAYLAND_DISPLAY")
            .env("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json")
            .env("DRIVE_HOME", home)
            .env("DRIVE_UI_MAP", &map)
            .envs(envs.iter().copied())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let s = Self {
            display,
            x,
            window,
            more: Vec::new(),
            tool: tool.into(),
            size,
            map,
        };
        s.until_drawn();
        s
    }

    /// Another window above this one, on the same display and clipboard.
    /// The keyboard follows the pointer, so it takes the keys.
    #[allow(dead_code)]
    pub fn above(&mut self, bin: &str, home: &Path) {
        let log = fs::File::create(home.join("window.log")).unwrap();
        self.map = home.join("window.map");
        let _ = fs::remove_file(&self.map);
        self.more.push(
            Command::new(bin)
                .env("DISPLAY", &self.display)
                .env_remove("WAYLAND_DISPLAY")
                .env("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json")
                .env("DRIVE_HOME", home)
                .env("DRIVE_UI_MAP", &self.map)
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .unwrap(),
        );
        self.until_drawn();
    }

    /// Ends the window with everything in its process group, as a terminal
    /// or a session that closes does.
    #[allow(dead_code)]
    #[track_caller]
    pub fn end_group(&self) {
        let group = format!("-{}", self.window.id());
        let st = Command::new("kill").args(["-KILL", "--", &group]).status();
        assert!(st.unwrap().success());
        let stat = format!("/proc/{}/stat", self.window.id());
        until("the end of the window", || {
            fs::read_to_string(&stat).map_or(true, |s| s.contains(") Z"))
        });
    }

    fn until_drawn(&self) {
        until("the window", || self.map.exists());
        self.settled();
    }

    fn read_map(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&fs::read(&self.map).ok()?).ok()
    }

    /// Waits until the window has done what it was sent, and has drawn it:
    /// it counts a key that comes after all that. The key comes again while
    /// the window does not have the keyboard yet.
    #[track_caller]
    fn settled(&self) {
        let counted = || self.read_map().and_then(|m| m["counted"].as_u64());
        let before = counted();
        let mut sent: Option<Instant> = None;
        until_ok("the window to count a key", || {
            if counted() > before {
                return Ok(());
            }
            if sent.is_none_or(|at| at.elapsed() > Duration::from_secs(3)) {
                self.tool(&["key", "ctrl+alt+shift+F12"]);
                sent = Some(Instant::now());
            }
            Err(fs::read_to_string(&self.map).unwrap_or_default())
        });
    }

    /// The control with this identifier or name, or the one whose name
    /// holds these words. The last one drawn is the topmost.
    pub fn find(&self, name: &str) -> Option<Control> {
        let map = self.read_map()?;
        let list = map["controls"].as_array()?;
        let text = |c: &serde_json::Value, k: &str| c[k].as_str().unwrap_or("").to_string();
        let c = list
            .iter()
            .rev()
            .find(|c| text(c, "id") == name)
            .or_else(|| list.iter().rev().find(|c| text(c, "label") == name))
            .or_else(|| list.iter().rev().find(|c| text(c, "label").contains(name)))?;
        let n = |k: &str| c[k].as_f64().unwrap_or(0.);
        let of = |k: &str| map[k].as_f64().unwrap_or(0.);
        Some(Control {
            label: text(c, "label"),
            x: (of("left") + n("x") + n("w") / 2.) as i32,
            y: (of("top") + n("y") + n("h") / 2.) as i32,
            width: n("w") as i32,
            height: n("h") as i32,
            on: c["on"] != false,
        })
    }

    /// Waits until a control shows, stays where it is and answers a press: a
    /// button can be off while the window asks the daemon.
    #[track_caller]
    fn wait_on(&self, name: &str) -> Control {
        until_ok(&format!("the control {name:?} to answer"), || {
            let c = self.wait_for(name);
            if c.on {
                return Ok(c);
            }
            Err(fs::read_to_string(&self.map).unwrap_or_default())
        })
    }

    /// Waits until a control shows and stays where it is.
    #[track_caller]
    pub fn wait_for(&self, name: &str) -> Control {
        let mut last: Option<Control> = None;
        until_ok(&format!("the control {name:?}"), || {
            let now = self.find(name);
            let stays = matches!((&last, &now), (Some(a), Some(b)) if (a.x, a.y) == (b.x, b.y));
            last = now;
            match &last {
                Some(c) if stays => Ok(c.clone()),
                _ => Err(fs::read_to_string(&self.map).unwrap_or_default()),
            }
        })
    }

    /// Turns the wheel over the middle of the window until a control shows
    /// that a small window has below its end.
    #[allow(dead_code)]
    #[track_caller]
    pub fn reach(&self, name: &str) -> Control {
        until_ok(&format!("the control {name:?} further down"), || {
            let map = self.read_map().unwrap_or_default();
            // One that is cut off at the end is not reached yet.
            let end = map["top"].as_f64().unwrap_or(0.) + map["height"].as_f64().unwrap_or(0.);
            if self
                .find(name)
                .is_some_and(|c| f64::from(c.y + c.height / 2) < end - 8.)
            {
                return Ok(());
            }
            let half = |at: &str, size: &str| {
                (map[at].as_f64().unwrap_or(0.) + map[size].as_f64().unwrap_or(0.) / 2.) as i32
            };
            self.wheel(half("left", "width"), half("top", "height"), 2);
            Err(map.to_string())
        });
        self.wait_for(name)
    }

    /// Waits until a control is gone.
    #[allow(dead_code)]
    #[track_caller]
    pub fn wait_gone(&self, name: &str) {
        until(&format!("the end of {name}"), || self.find(name).is_none());
    }

    #[track_caller]
    pub fn press(&self, name: &str) {
        let c = self.wait_on(name);
        self.act(&[
            "mousemove",
            &c.x.to_string(),
            &c.y.to_string(),
            "click",
            "1",
        ]);
    }

    #[allow(dead_code)]
    #[track_caller]
    pub fn press_twice(&self, name: &str) {
        let c = self.wait_on(name);
        self.act(&["mousemove", &c.x.to_string(), &c.y.to_string()]);
        self.act(&["click", "--repeat", "2", "--delay", "80", "1"]);
    }

    /// The middle button, which pastes what was selected last.
    #[allow(dead_code)]
    #[track_caller]
    pub fn middle_press(&self, name: &str) {
        let c = self.wait_on(name);
        self.act(&["mousemove", &c.x.to_string(), &c.y.to_string()]);
        self.act(&["click", "2"]);
    }

    #[allow(dead_code)]
    #[track_caller]
    pub fn right_press(&self, name: &str) {
        let c = self.wait_on(name);
        self.act(&[
            "mousemove",
            &c.x.to_string(),
            &c.y.to_string(),
            "click",
            "3",
        ]);
    }

    /// Does this with the keyboard or the mouse, and waits until the window
    /// has done its part.
    #[track_caller]
    pub fn act(&self, args: &[&str]) {
        self.tool(args);
        self.settled();
    }

    /// Points at a place, and looks at the window while the pointer is there.
    /// The key that `settled` sends would end what shows under it.
    #[allow(dead_code)]
    #[track_caller]
    pub fn point(&self, at: &Control, shows: &str, picture: &str) -> Control {
        // A pointer that is there already moves nothing.
        for by in [3, 0] {
            let (x, y) = (at.x - by, at.y);
            self.tool(&["mousemove", &x.to_string(), &y.to_string()]);
        }
        let seen = self.wait_for(shows);
        self.save(picture);
        seen
    }

    fn tool(&self, args: &[&str]) {
        let st = Command::new(&self.tool)
            .env("DISPLAY", &self.display)
            .args(args)
            .status()
            .unwrap();
        assert!(st.success(), "{args:?}");
    }

    #[track_caller]
    pub fn keys(&self, keys: &[&str]) {
        for k in keys {
            self.act(&["key", "--clearmodifiers", k]);
        }
    }

    #[track_caller]
    pub fn write(&self, text: &str) {
        self.act(&["type", "--delay", "15", text]);
    }

    /// Turns the wheel down over a point.
    #[allow(dead_code)]
    #[track_caller]
    pub fn wheel(&self, x: i32, y: i32, turns: u32) {
        self.act(&["mousemove", &x.to_string(), &y.to_string()]);
        self.act(&[
            "click",
            "--repeat",
            &turns.to_string(),
            "--delay",
            "20",
            "5",
        ]);
    }

    #[allow(dead_code)]
    #[track_caller]
    pub fn resize(&self, w: u32, h: u32) {
        // As a window manager does, never larger than the screen.
        let (w, h) = (w.min(self.size.0), h.min(self.size.1));
        let (w, h) = (w.to_string(), h.to_string());
        // The keys follow the pointer, which stays inside.
        self.tool(&["mousemove", "200", "200"]);
        self.tool(&["search", "--name", "^Drive$", "windowsize", &w, &h]);
        until("the new size", || {
            let of = |m: &serde_json::Value, k: &str| m[k].as_f64().map(|n| n.to_string());
            self.read_map().is_some_and(|m| {
                of(&m, "width") == Some(w.clone()) && of(&m, "height") == Some(h.clone())
            })
        });
    }

    /// Whether a part of the screen shows strong colours, as a photo does
    /// and the icons do not.
    #[allow(dead_code)]
    pub fn has_color(&self, x: u32, y: u32, w: u32, h: u32) -> bool {
        let out = Command::new("/usr/bin/ffmpeg")
            .args(["-loglevel", "error", "-f", "x11grab", "-video_size"])
            .arg(format!("{w}x{h}"))
            .args(["-i", &format!("{}+{x},{y}", self.display)])
            .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .unwrap();
        let strong = |p: &&[u8; 3]| p.iter().max().unwrap() - p.iter().min().unwrap() > 120;
        out.stdout.as_chunks().0.iter().filter(strong).count() > 40
    }

    #[track_caller]
    pub fn picture(&self, name: &str) {
        if std::env::var("SHOTS").is_ok() {
            self.settled();
            self.save(name);
        }
    }

    fn save(&self, name: &str) {
        let Ok(dir) = std::env::var("SHOTS") else {
            return;
        };
        let _ = Command::new("/usr/bin/ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-y",
                "-f",
                "x11grab",
                "-video_size",
                &format!("{}x{}", self.size.0, self.size.1),
                "-i",
            ])
            .arg(&self.display)
            .args(["-frames:v", "1"])
            .arg(PathBuf::from(dir).join(format!("desk-{name}.png")))
            .status();
    }
}

pub use super::{until, until_ok};
