//! Where the daemon keeps its files. The state folder and the runtime
//! folder are readable by the user only.

use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Paths {
    /// The journal, the sealed keystore, the token and the settings.
    pub state: PathBuf,
    /// The socket.
    pub runtime: PathBuf,
}

impl Paths {
    /// `DRIVE_HOME` puts both folders below one directory; otherwise they
    /// follow the XDG base directories.
    pub fn from_env() -> Result<Self, String> {
        if let Ok(home) = std::env::var("DRIVE_HOME") {
            let home = PathBuf::from(home);
            return Ok(Self {
                state: home.join("state"),
                runtime: home.join("run"),
            });
        }
        let home = std::env::var("HOME").map_err(|_| "HOME is not set".to_string())?;
        let state = std::env::var("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(&home).join(".local/state"))
            .join("drive");
        let runtime = std::env::var("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .map_err(|_| {
                "XDG_RUNTIME_DIR is not set; the daemon needs a runtime folder".to_string()
            })?
            .join("drive");
        Ok(Self { state, runtime })
    }

    /// Makes both folders with mode 0700 and refuses folders that others
    /// can read.
    pub fn prepare(&self) -> Result<(), String> {
        for dir in [&self.state, &self.runtime] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?;
            let mode = fs::metadata(dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?
                .permissions()
                .mode();
            if mode & 0o077 != 0 {
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("{}: {e}", dir.display()))?;
            }
        }
        Ok(())
    }

    pub fn socket(&self) -> PathBuf {
        self.runtime.join("daemon.sock")
    }
    pub fn token(&self) -> PathBuf {
        self.state.join("daemon.token")
    }
    pub fn journal(&self) -> PathBuf {
        self.state.join("journal.sqlite")
    }
    pub fn keystore(&self) -> PathBuf {
        self.state.join("keystore.sealed")
    }
    pub fn settings(&self) -> PathBuf {
        self.state.join("settings.json")
    }
    /// What unlocks the keystore together with the keyring of the session.
    pub fn keyring(&self) -> PathBuf {
        self.state.join("keyring.json")
    }
    /// Is there after the lock command, so that the keyring does not undo
    /// it. The runtime folder ends with the session of the system.
    pub fn held(&self) -> PathBuf {
        self.runtime.join("locked")
    }
    /// Is there after an owner device removed this one, until the next vault.
    pub fn removed(&self) -> PathBuf {
        self.state.join("removed")
    }
    pub fn limits(&self) -> PathBuf {
        self.state.join("limits.json")
    }
}

/// Writes a file readable by the user only, through a synced temporary
/// file and a rename.
pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(fail)?;
    f.write_all(bytes).map_err(fail)?;
    f.sync_all().map_err(fail)?;
    fs::rename(&tmp, path).map_err(fail)?;
    if let Some(dir) = path.parent() {
        fs::File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(fail)?;
    }
    Ok(())
}
