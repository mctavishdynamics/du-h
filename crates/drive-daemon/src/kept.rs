//! The vaults that this computer set aside to use another server. Each is a
//! folder with everything that the state folder held, moved as it was.
//! The move is recorded first and done at the next start, before anything
//! opens a file, so that a crash in the middle only continues it.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::daemon::Daemon;
use crate::paths::{write_private, Paths};

/// What belongs to this computer and not to a vault.
const STAYS: &[&str] = &[
    "kept",
    "switch.json",
    "daemon.token",
    "daemon.lock",
    "limits.json",
    "screen-lock",
    "window.json",
];

#[derive(Serialize, Deserialize)]
struct Switch {
    /// The present files still have to leave.
    leave: bool,
    /// The folder that takes them; none when they hold no vault.
    aside: Option<String>,
    /// The folder that comes back.
    back: Option<String>,
}

fn folder(paths: &Paths) -> PathBuf {
    paths.state.join("kept")
}

fn record(paths: &Paths) -> PathBuf {
    paths.state.join("switch.json")
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
    fs::read_dir(dir)
        .map_err(fail)?
        .map(|e| e.map(|e| e.path()).map_err(fail))
        .collect()
}

fn move_into(from: &Path, dir: &Path) -> Result<(), String> {
    let to = dir.join(from.file_name().ok_or("a file without a name")?);
    fs::rename(from, &to).map_err(|e| format!("{}: {e}", from.display()))
}

fn sync(dir: &Path) -> Result<(), String> {
    fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| format!("{}: {e}", dir.display()))
}

/// Finishes a recorded switch.
pub fn finish(paths: &Paths) -> Result<(), String> {
    let Ok(text) = fs::read(record(paths)) else {
        return Ok(());
    };
    let mut s: Switch = serde_json::from_slice(&text).map_err(|e| format!("switch.json: {e}"))?;
    if s.leave {
        let aside = s.aside.as_ref().map(|name| folder(paths).join(name));
        if let Some(dir) = &aside {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        for path in entries(&paths.state)? {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if STAYS.contains(&name) {
                continue;
            }
            match &aside {
                Some(dir) => move_into(&path, dir)?,
                // Without a vault there is an empty journal and perhaps an
                // account session. Anything else stays.
                None if name.starts_with("journal.sqlite") || name.starts_with("account.") => {
                    fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?
                }
                None => {}
            }
        }
        if let Some(dir) = &aside {
            sync(dir)?;
        }
        sync(&paths.state)?;
        s.leave = false;
        write_private(
            &record(paths),
            &serde_json::to_vec(&s).expect("a switch serializes"),
        )?;
    }
    // It was about the vault that was here before.
    let _ = fs::remove_file(paths.removed());
    if let Some(name) = &s.back {
        let dir = folder(paths).join(name);
        if dir.exists() {
            for path in entries(&dir)? {
                move_into(&path, &paths.state)?;
            }
            sync(&paths.state)?;
            fs::remove_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
    }
    // The lock command was about the vault that left.
    let _ = fs::remove_file(paths.held());
    fs::remove_file(record(paths)).map_err(|e| format!("switch.json: {e}"))
}

/// The vaults set aside, the latest first. Their names are sealed.
pub fn list(paths: &Paths) -> Vec<Value> {
    let mut out: Vec<Value> = entries(&folder(paths))
        .unwrap_or_default()
        .iter()
        .filter_map(|dir| {
            let id = dir.file_name()?.to_str()?;
            let at: u64 = id.rsplit_once('-')?.1.parse().ok()?;
            let read = |p: PathBuf| serde_json::from_slice::<Value>(&fs::read(p).ok()?).ok();
            let s = read(dir.join("settings.json")).or_else(|| {
                let shared = entries(&dir.join("shared")).ok()?;
                shared.into_iter().find_map(|d| read(d.join("share.json")))
            })?;
            Some(json!({ "id": id, "vault": s["vault"], "service": s["service"], "at": at }))
        })
        .collect();
    out.sort_by_key(|v| std::cmp::Reverse(v["at"].as_u64()));
    out
}

impl Daemon {
    /// Sets the present vault aside and brings back `back`, or none. The
    /// process starts again after the answer and moves the files then.
    pub fn switch(&self, back: Option<&str>) -> Result<Value, String> {
        let vault = self.vault_id();
        let back = match back {
            None if vault.is_none() && !self.has_ring() => {
                return Err("this computer holds no vault".into())
            }
            None => None,
            Some(id) => Some(
                list(&self.paths)
                    .iter()
                    .filter_map(|v| v["id"].as_str())
                    .find(|k| *k == id)
                    .ok_or("no such vault is set aside on this computer")?
                    .to_string(),
            ),
        };
        if vault.is_none() && self.paths.keystore().exists() {
            return Err("the settings of the present vault cannot be read".into());
        }
        // Nothing changes the files after this, except what lock records.
        self.leaving.store(true, Ordering::SeqCst);
        let at = drive_client::system_clock();
        // Shared folders without a vault of the person leave like one.
        let aside = match vault {
            Some(v) => Some(format!("{v}-{at}")),
            None => self.has_ring().then(|| format!("shared-{at}")),
        };
        let recorded = self.lock_all().and_then(|_| {
            write_private(
                &record(&self.paths),
                &serde_json::to_vec(&Switch {
                    leave: true,
                    aside,
                    back,
                })
                .expect("a switch serializes"),
            )
        });
        if let Err(e) = recorded {
            self.leaving.store(false, Ordering::SeqCst);
            return Err(e);
        }
        Ok(json!({ "switching": true }))
    }

    pub fn is_leaving(&self) -> bool {
        self.leaving.load(Ordering::SeqCst)
    }
}

/// Starts this program again in the same process, with the same arguments,
/// so that a service manager sees no end.
pub fn start_again() -> ! {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().unwrap_or_else(|_| "drive".into());
    // An update replaced the file: the new one is at the same place.
    let name = exe.to_string_lossy();
    let exe = PathBuf::from(name.strip_suffix(" (deleted)").unwrap_or(&name));
    let e = std::process::Command::new(&exe)
        .args(std::env::args_os().skip(1))
        .exec();
    eprintln!("the daemon did not start again: {}: {e}", exe.display());
    std::process::exit(1)
}
