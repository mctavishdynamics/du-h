//! What the window remembers for its next start, and that only one of it
//! runs. The file holds the shape of the window and no name of the vault.

use std::io::{Read, Write};

use drive_system::link::{Listener, Stream};

use super::*;

/// The shape of the window at the last start. A value that is missing, as
/// in the file of an older version, has its first form.
#[derive(Debug, PartialEq)]
pub struct Saved {
    /// The one column of a narrow window shows tiles.
    pub grid: bool,
    /// The upper half of a wide one does.
    pub tiles: bool,
    pub sort: (By, bool),
    /// The height of the columns, once a person chose one.
    pub low: Option<f32>,
    /// Left, top, width and height.
    pub bounds: Option<[f32; 4]>,
    pub maximized: bool,
    /// The size of everything, in percent.
    pub zoom: u32,
}

/// The sizes that a person can choose, in percent.
const ZOOMS: [u32; 8] = [80, 90, 100, 110, 125, 150, 175, 200];

/// The size of everything, from what the system asks for text and what the
/// person chose here.
pub(super) fn scale(system: f32, zoom: u32) -> f32 {
    let system = if system.is_finite() && system > 0. { system } else { 1. };
    (system * zoom as f32 / 100.).clamp(0.75, 3.)
}

/// What is read once before the window opens, so that no disk holds it up.
pub struct First {
    pub shape: Saved,
    /// What this computer calls itself.
    pub host: String,
    /// The daemon is a service of the session.
    pub unit: bool,
    /// The program that starts it otherwise.
    pub program: PathBuf,
}

pub fn read(state: &Path) -> First {
    let host = drive_system::process::host_name().unwrap_or_default();
    First { shape: shape(state), host: host.trim().into(), unit: setup::has_unit(), program: setup::program() }
}

fn shape(state: &Path) -> Saved {
    let v: Value = std::fs::read(state.join("window.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let by = match text(&v, "sort") { "size" => By::Size, "time" => By::Time, _ => By::Name };
    let n: Vec<f32> = v["bounds"].as_array().into_iter().flatten().filter_map(|n| Some(n.as_f64()? as f32)).collect();
    Saved {
        grid: v["grid"] == true,
        sort: (by, v["down"] == true),
        tiles: v["tiles"] != false,
        low: v["low"].as_f64().map(|n| n as f32).filter(|n| (1. ..10_000.).contains(n)),
        bounds: <[f32; 4]>::try_from(n).ok().filter(|b| b[2] >= 560. && b[3] >= 400. && b.iter().all(|x| x.abs() < 1e5)),
        maximized: v["maximized"] == true,
        zoom: v["zoom"].as_u64().map(|z| z as u32).filter(|z| ZOOMS.contains(z)).unwrap_or(100),
    }
}

/// The number of the newest shape that was written, so that a slow disk
/// never puts an older one over it.
pub(super) type Newest = Arc<std::sync::Mutex<usize>>;

fn write(state: &Path, s: &Saved) -> std::io::Result<()> {
    let by = match s.sort.0 { By::Name => "name", By::Size => "size", By::Time => "time" };
    let v = json!({"grid": s.grid, "sort": by, "down": s.sort.1, "tiles": s.tiles, "low": s.low, "bounds": s.bounds, "maximized": s.maximized, "zoom": s.zoom});
    let part = state.join("window.json.part");
    std::fs::write(&part, v.to_string())?;
    std::fs::rename(part, state.join("window.json"))
}

impl Drive {
    /// Writes the shape of the window. The next start may lose it, so a
    /// failure is only noted.
    pub(super) fn keep(&mut self, window: &Window, cx: &mut Context<Self>) -> gpui::Task<()> {
        self.moved += 1;
        let (mine, newest, paths) = (self.moved, self.newest.clone(), self.paths.clone());
        let whole = window.window_bounds();
        let b = whole.get_bounds();
        let s = Saved {
            grid: self.grid,
            sort: self.list.sort,
            tiles: self.tiles,
            low: self.low,
            bounds: Some([b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from)),
            maximized: window.is_maximized(),
            zoom: self.zoom,
        };
        cx.background_spawn(async move {
            let mut newest = newest.lock().unwrap_or_else(|e| e.into_inner());
            if *newest > mine || !paths.state.is_dir() {
                return;
            }
            *newest = mine;
            if let Err(e) = write(&paths.state, &s) {
                eprintln!("the shape of the window was not kept: {e}");
            }
        })
    }

    /// One size up or down, or back to the first one.
    pub(super) fn resize(&mut self, up: Option<bool>, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom = match up {
            None => 100,
            Some(true) => ZOOMS.into_iter().find(|z| *z > self.zoom).unwrap_or(200),
            Some(false) => ZOOMS.into_iter().rev().find(|z| *z < self.zoom).unwrap_or(80),
        };
        self.keep_later(window, cx);
        self.say(format!("Text at {} %.", self.zoom), cx);
        cx.notify();
    }

    /// Writes it once the window has stayed as it is for a moment.
    pub(super) fn keep_later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.moved += 1;
        let mine = self.moved;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            this.update_in(cx, |this, window, cx| {
                if this.moved == mine {
                    this.keep(window, cx).detach();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Closes the window once its shape is written. A disk that does not
    /// answer holds it up for a second and no longer.
    pub(super) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kept = self.keep(window, cx);
        let wait = cx.background_executor().timer(Duration::from_secs(1));
        for over in [kept, wait] {
            cx.spawn_in(window, async move |this, cx| {
                over.await;
                this.update_in(cx, |_, window, _| window.remove_window()).ok();
            })
            .detach();
        }
    }
}

/// The window of this user that came first.
pub enum Start {
    /// This one: `Receiver` says when another start asks for it,
    /// and for which page, if for one.
    First(futures_channel::mpsc::UnboundedReceiver<String>),
    /// Another runs, and comes to the front.
    Second,
}

/// One short line from the other window, or nothing.
fn line(s: &mut Stream) -> String {
    let mut line = Vec::new();
    let mut one = [0];
    while line.len() < 100 && s.read_exact(&mut one).is_ok() && one[0] != b'\n' {
        line.push(one[0]);
    }
    String::from_utf8(line).unwrap_or_default()
}

/// Takes the place of the only window, or asks the one that has it to show
/// itself. Without a runtime folder every window is the first.
pub fn start(runtime: &Path, page: &str) -> Start {
    let (tx, rx) = futures_channel::mpsc::unbounded();
    if runtime.as_os_str().is_empty() {
        return Start::First(rx);
    }
    let socket = runtime.join("window.sock");
    let _ = drive_system::private::dir(runtime);
    // Held for as long as this program runs, so that two starts at one
    // moment do not both take the socket for a left one.
    let lock = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(runtime.join("window.lock"));
    if let Ok(lock) = lock {
        if matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)) {
            for _ in 0..20 {
                if let Ok(mut s) = Stream::connect(&socket) {
                    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    if s.write_all(format!("show {page}\n").as_bytes()).is_ok() && s.end_writing().is_ok() && line(&mut s) == "shown" {
                        return Start::Second;
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            // It holds the lock and does not answer; a window is better
            // than none.
            return Start::First(rx);
        }
        std::mem::forget(lock);
    }
    let _ = Listener::clear(&socket);
    if let Ok(listener) = Listener::bind(&socket) {
        std::thread::spawn(move || {
            loop {
                let Ok(mut s) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                };
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                if let Some(page) = line(&mut s).strip_prefix("show ")
                    && tx.unbounded_send(page.trim().into()).is_ok()
                {
                    let _ = s.write_all(b"shown\n");
                }
            }
        });
    }
    Start::First(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shape_survives_and_an_older_file_still_reads() {
        let dir = std::env::temp_dir().join(format!("drive-saved-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(shape(&dir), Saved { grid: false, sort: (By::Name, false), tiles: true, low: None, bounds: None, maximized: false, zoom: 100 });
        std::fs::write(dir.join("window.json"), r#"{"grid":true,"panel":true}"#).unwrap();
        assert!(shape(&dir).grid);
        let s = Saved { grid: true, sort: (By::Time, true), tiles: false, low: Some(310.), bounds: Some([5., 6., 900., 700.]), maximized: false, zoom: 150 };
        write(&dir, &s).unwrap();
        assert_eq!(shape(&dir), s);
        // A size that no window has is not taken.
        std::fs::write(dir.join("window.json"), r#"{"bounds":[0,0,10,10]}"#).unwrap();
        assert_eq!(shape(&dir).bounds, None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_second_start_asks_the_first() {
        let dir = std::env::temp_dir().join(format!("drive-start-{}", std::process::id()));
        let Start::First(mut rx) = start(&dir, "") else { panic!("nobody was there") };
        // A lock belongs to the open file, so the same process may ask.
        assert!(matches!(start(&dir, "transfers"), Start::Second));
        assert_eq!(rx.try_recv().unwrap(), "transfers");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
