//! Where the daemon keeps its files. The state folder and the runtime
//! folder are readable by the user only.

use std::fs;
use std::path::PathBuf;

use drive_system::private;

#[derive(Clone, Debug)]
pub struct Paths {
    /// The journal, the sealed keystore, the token and the settings.
    pub state: PathBuf,
    /// The socket.
    pub runtime: PathBuf,
}

impl Paths {
    /// `DRIVE_HOME` puts both folders below one directory; otherwise they
    /// follow the rules of the system, such as the XDG base directories.
    pub fn from_env() -> Result<Self, String> {
        if let Ok(home) = std::env::var("DRIVE_HOME") {
            let home = PathBuf::from(home);
            return Ok(Self {
                state: home.join("state"),
                runtime: home.join("run"),
            });
        }
        let (state, runtime) = drive_system::folders::standard()?;
        Ok(Self { state, runtime })
    }

    /// Makes both folders with mode 0700 and refuses folders that others
    /// can read.
    pub fn prepare(&self) -> Result<(), String> {
        for dir in [&self.state, &self.runtime] {
            private::dir(dir)
                .and_then(|()| private::close_to_others(dir))
                .map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        // A lock by hand lasts as long as the session of the system. Where
        // the runtime folder outlives that, a new start ends it.
        let of = |p: PathBuf| fs::metadata(p).and_then(|m| m.modified()).ok();
        if let (Some(held), Some(start)) = (of(self.held()), drive_system::process::started()) {
            if held < start {
                let _ = fs::remove_file(self.held());
            }
        }
        Ok(())
    }

    /// Makes this process the only daemon of the state folder, as long as
    /// the file stays open. A program that starts in its place takes it anew.
    pub fn lock(&self) -> Result<fs::File, String> {
        let path = self.state.join("daemon.lock");
        let file = private::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        file.try_lock().map_err(|e| match e {
            fs::TryLockError::WouldBlock => "a daemon already runs for this user".to_string(),
            fs::TryLockError::Error(e) => format!("{}: {e}", path.display()),
        })?;
        Ok(file)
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
    /// What the last session verified, sealed for this device. It can be
    /// deleted at any time: the next unlock then reads the whole vault.
    pub fn vault_cache(&self) -> PathBuf {
        self.state.join("vault.cache")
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
    /// Is there while the vault locks with the screen. It is about this
    /// computer and stays when a vault is set aside.
    pub fn screen_lock(&self) -> PathBuf {
        self.state.join("screen-lock")
    }
    /// Readable copies for the programs that open them, until the next lock.
    pub fn opened(&self) -> PathBuf {
        self.state.join("opened")
    }
    /// The files of a recovery drill, while it runs.
    pub fn drill(&self) -> PathBuf {
        self.state.join("drill")
    }
    /// A job on an old vault that has no journal to be kept in: `import`
    /// before there is a vault here, and `restore`.
    pub fn old_vault(&self, job: &str) -> PathBuf {
        self.state.join(format!("{job}-old-vault.json"))
    }
    /// The vault that removed this device, from the verified removal until
    /// the next vault. A start that finds it goes on with the erasure.
    pub fn removed(&self) -> PathBuf {
        self.state.join("removed")
    }
    /// What the mount keeps, in a folder for each vault.
    pub fn files(&self) -> PathBuf {
        self.state.join("files")
    }
    pub fn limits(&self) -> PathBuf {
        self.state.join("limits.json")
    }
}

/// A folder that only the user can read, with those above it.
pub fn private_dir(path: &std::path::Path) -> Result<(), String> {
    private::dir(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Writes a file readable by the user only, through a synced temporary
/// file and a rename. The temporary file is always a new one.
pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", &drive_archive::Id::random().hex()[..12]));
    private::write(path, &path.with_file_name(name), bytes)
        .map_err(|e| format!("{}: {e}", path.display()))
}
