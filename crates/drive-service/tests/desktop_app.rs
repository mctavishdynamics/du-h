//! The desktop window on a virtual display, driven with the keyboard and
//! the mouse, against a daemon and the service. What the window did is
//! checked through the daemon's own command line. DRIVE_TEST_DESKTOP names
//! the built window (see desktop/), DRIVE_TEST_XDOTOOL the xdotool program;
//! also needs DRIVE_TEST_DATABASE_URL, Xvfb and FFmpeg. SHOTS=<folder>
//! saves pictures of the surfaces.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::*;

struct Screen {
    display: String,
    x: Child,
    window: Child,
    tool: String,
}

impl Drop for Screen {
    fn drop(&mut self) {
        for c in [&mut self.window, &mut self.x] {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Screen {
    fn open(bin: &str, tool: &str, home: &Path) -> Self {
        // The process number keeps displays of parallel tests apart.
        let display = format!(":{}", 200 + std::process::id() % 700);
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
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let s = Self {
            display,
            x,
            window,
            tool: tool.into(),
        };
        std::thread::sleep(Duration::from_secs(4));
        s
    }

    fn act(&self, args: &[&str]) {
        let st = Command::new(&self.tool)
            .env("DISPLAY", &self.display)
            .args(args)
            .status()
            .unwrap();
        assert!(st.success(), "{args:?}");
        std::thread::sleep(Duration::from_millis(250));
    }

    fn keys(&self, keys: &[&str]) {
        for k in keys {
            self.act(&["key", "--clearmodifiers", k]);
        }
    }

    fn write(&self, text: &str) {
        self.act(&["type", "--delay", "15", text]);
    }

    fn click(&self, x: i32, y: i32) {
        self.act(&["mousemove", &x.to_string(), &y.to_string(), "click", "1"]);
    }

    fn picture(&self, name: &str) {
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

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn the_window_unlocks_browses_and_changes_the_vault() {
    let (Ok(bin), Ok(tool)) = (
        std::env::var("DRIVE_TEST_DESKTOP"),
        std::env::var("DRIVE_TEST_XDOTOOL"),
    ) else {
        eprintln!("skipped: DRIVE_TEST_DESKTOP or DRIVE_TEST_XDOTOOL is not set");
        return;
    };
    let Some(w) = World::new() else {
        eprintln!("skipped: DRIVE_TEST_DATABASE_URL is not set");
        return;
    };
    let drive = workspace_bin("drive-daemon", "drive");
    let home = w.dir.path().join("device");
    let s = |p: &Path| p.display().to_string();
    let (token, pass) = (w.dir.path().join("token"), w.dir.path().join("pass"));
    fs::write(&token, w.idp.token("owner")).unwrap();
    fs::write(&pass, "window passphrase\n").unwrap();
    let d = DaemonProc::spawn(&drive, &home, "");
    let ok = |args: &[&str]| {
        let (code, r) = d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    };
    ok(&[
        "create-vault",
        "--service",
        &w.service.url,
        "--token-file",
        &s(&token),
        "--passphrase-file",
        &s(&pass),
        "--kit-out",
        &s(&w.dir.path().join("kit")),
        "--label",
        "test computer",
    ]);
    // The kit proves itself before recovery counts as ready.
    let r = ok(&["test-kit", &s(&w.dir.path().join("kit"))]);
    assert_eq!(r["recovery"], "recovery-ready");
    ok(&["mkdir", "/Holiday"]);
    let files = w.dir.path().join("files");
    fs::create_dir_all(&files).unwrap();
    fs::write(files.join("notes.txt"), b"some notes\n").unwrap();
    let photo = files.join("photo.png");
    let st = Command::new("/usr/bin/ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=900x600:rate=1",
            "-frames:v",
            "1",
        ])
        .arg(&photo)
        .status()
        .unwrap();
    assert!(st.success());
    ok(&["upload", &s(&files.join("notes.txt")), "/", "--wait"]);
    ok(&["upload", &s(&photo), "/", "--wait"]);
    ok(&["access", "add", "copy", "--source", &s(&w.target)]);
    ok(&["access", "check", "copy"]);
    ok(&["lock"]);

    let names = |path: &str| -> Vec<String> {
        let (_, r) = d.cli(&["ls", path]);
        r["entries"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|e| e["name"].as_str().unwrap().to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    let locked = || d.cli(&["status"]).1["locked"] == true;

    let v = Screen::open(&bin, &tool, &home);
    v.picture("01-locked");
    // A wrong passphrase stays locked; the field has the focus at once.
    v.write("wrong one");
    v.keys(&["Return"]);
    std::thread::sleep(Duration::from_secs(2));
    assert!(locked());
    v.picture("02-refused");
    v.keys(&["ctrl+a"]);
    v.write("window passphrase");
    v.keys(&["Return"]);
    until("the unlock", || !locked());
    std::thread::sleep(Duration::from_secs(2));
    v.picture("03-files");

    // The list has the focus: folder, notes.txt, photo.png.
    v.keys(&["Down", "Down", "space"]);
    std::thread::sleep(Duration::from_secs(1));
    v.picture("04-panel");
    v.keys(&["space", "Up", "F2"]);
    v.picture("05-rename");
    // The name without its extension is selected.
    v.write("diary");
    v.keys(&["Return"]);
    until("the rename", || {
        names("/").contains(&"diary.txt".to_string())
    });
    std::thread::sleep(Duration::from_secs(1));
    v.keys(&["Home", "Down", "Delete"]);
    until("the trash", || {
        !names("/").contains(&"diary.txt".to_string())
    });

    // Search in another case, and back.
    v.keys(&["ctrl+f"]);
    v.write("PHOTO");
    std::thread::sleep(Duration::from_secs(1));
    v.picture("06-search");
    v.keys(&["Escape"]);

    // Into the folder and a new folder there, with the mouse.
    v.keys(&["Home", "Return"]);
    std::thread::sleep(Duration::from_secs(1));
    v.click(1005, 42);
    v.write("Beach");
    v.picture("07-new-folder");
    v.keys(&["Return"]);
    until("the new folder", || names("/Holiday") == ["Beach"]);

    for (y, name) in [
        (0, "transfers"),
        (1, "trash"),
        (2, "storage"),
        (3, "devices"),
        (4, "settings"),
    ] {
        v.click(100, 612 + y * 29);
        std::thread::sleep(Duration::from_millis(800));
        v.picture(&format!("08-{name}"));
    }
    // Lock from the sidebar: the daemon is locked and stays up.
    v.click(100, 612 + 5 * 29);
    until("the lock", locked);
    v.picture("09-locked-again");
}
