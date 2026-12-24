//! Where the programs keep their files, when `DRIVE_HOME` does not say.

use std::path::PathBuf;

/// The state folder and the runtime folder of this user.
pub fn standard() -> Result<(PathBuf, PathBuf), String> {
    of(|name| std::env::var_os(name).map(PathBuf::from))
}

/// The base directories of XDG.
#[cfg(not(any(windows, target_os = "macos")))]
fn of(var: impl Fn(&str) -> Option<PathBuf>) -> Result<(PathBuf, PathBuf), String> {
    let home = var("HOME").ok_or("HOME is not set")?;
    let state = var("XDG_STATE_HOME").unwrap_or_else(|| home.join(".local/state"));
    let runtime = var("XDG_RUNTIME_DIR")
        .ok_or("XDG_RUNTIME_DIR is not set; the daemon needs a runtime folder")?;
    Ok((state.join("drive"), runtime.join("drive")))
}

/// Backups and the search of the system leave the runtime folder out. Its
/// path has to stay short, because a socket has at most 103 bytes there.
#[cfg(target_os = "macos")]
fn of(var: impl Fn(&str) -> Option<PathBuf>) -> Result<(PathBuf, PathBuf), String> {
    let home = var("HOME").ok_or("HOME is not set")?;
    let library = home.join("Library");
    Ok((
        library.join("Application Support/Drive"),
        library.join("Caches/Drive/run"),
    ))
}

/// The state never roams to another computer: its keys belong to this one.
#[cfg(windows)]
fn of(var: impl Fn(&str) -> Option<PathBuf>) -> Result<(PathBuf, PathBuf), String> {
    let local = var("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
    let drive = local.join("Drive");
    Ok((drive.join("state"), drive.join("run")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folders_belong_to_this_user() {
        let var = |name: &str| match name {
            "XDG_STATE_HOME" => None,
            n => Some(PathBuf::from(format!("/{n}"))),
        };
        let (state, runtime) = of(var).unwrap();
        assert_ne!(state, runtime);
        let below = if cfg!(windows) {
            "/LOCALAPPDATA"
        } else {
            "/HOME"
        };
        assert!(state.starts_with(below), "{}", state.display());
        assert!(of(|_| None).is_err());
    }
}
