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
}

impl Drop for Screen {
    fn drop(&mut self) {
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
        let x = Command::new("Xvfb")
            .args([&display, "-screen", "0", "1280x800x24"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_secs(1));
        let log = fs::File::create(home.join("window.log")).unwrap();
        let window = Command::new(bin)
            .env("DISPLAY", &display)
            .env_remove("WAYLAND_DISPLAY")
            .env("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json")
            .env("DRIVE_HOME", home)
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
        };
        std::thread::sleep(Duration::from_secs(4));
        s
    }

    /// Another window above this one, on the same display and clipboard.
    /// The keyboard follows the pointer, so it takes the keys.
    #[allow(dead_code)]
    pub fn above(&mut self, bin: &str, home: &Path) {
        let log = fs::File::create(home.join("window.log")).unwrap();
        self.more.push(
            Command::new(bin)
                .env("DISPLAY", &self.display)
                .env_remove("WAYLAND_DISPLAY")
                .env("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json")
                .env("DRIVE_HOME", home)
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .unwrap(),
        );
        std::thread::sleep(Duration::from_secs(4));
    }

    pub fn act(&self, args: &[&str]) {
        let st = Command::new(&self.tool)
            .env("DISPLAY", &self.display)
            .args(args)
            .status()
            .unwrap();
        assert!(st.success(), "{args:?}");
        std::thread::sleep(Duration::from_millis(250));
    }

    pub fn keys(&self, keys: &[&str]) {
        for k in keys {
            self.act(&["key", "--clearmodifiers", k]);
        }
    }

    pub fn write(&self, text: &str) {
        self.act(&["type", "--delay", "15", text]);
    }

    pub fn click(&self, x: i32, y: i32) {
        self.act(&["mousemove", &x.to_string(), &y.to_string(), "click", "1"]);
    }

    #[allow(dead_code)]
    pub fn right_click(&self, x: i32, y: i32) {
        self.act(&["mousemove", &x.to_string(), &y.to_string(), "click", "3"]);
    }

    pub fn picture(&self, name: &str) {
        let Ok(dir) = std::env::var("SHOTS") else {
            return;
        };
        std::thread::sleep(Duration::from_millis(500));
        let _ = Command::new("/usr/bin/ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-y",
                "-f",
                "x11grab",
                "-video_size",
                "1280x800",
                "-i",
            ])
            .arg(&self.display)
            .args(["-frames:v", "1"])
            .arg(PathBuf::from(dir).join(format!("desk-{name}.png")))
            .status();
    }
}

pub fn until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(200));
    }
}
