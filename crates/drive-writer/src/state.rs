//! The device state on disk: sealed with the local unlock passphrase and
//! readable only by the owner.

use std::fs;
use std::io::Write;
use std::path::Path;

use age::secrecy::SecretString;
use drive_archive::ArchiveError;
use zeroize::Zeroizing;

pub use drive_client::state::{DeviceState, Keys, RecoveryStatus};

/// Saves the sealed state atomically.
pub fn save(
    state: &DeviceState,
    path: &Path,
    passphrase: SecretString,
    work_factor: Option<u8>,
) -> Result<(), ArchiveError> {
    let sealed = state.seal(passphrase, work_factor);
    let tmp = path.with_extension("tmp");
    let mut file = open_private(&tmp)?;
    file.write_all(&sealed).map_err(io)?;
    file.sync_all().map_err(io)?;
    fs::rename(&tmp, path).map_err(io)?;
    Ok(())
}

/// Loads and opens the sealed state.
pub fn load(path: &Path, passphrase: SecretString) -> Result<DeviceState, ArchiveError> {
    let sealed = fs::read(path).map_err(|e| {
        ArchiveError::access(format!("cannot read device state {}: {e}", path.display()))
    })?;
    DeviceState::unseal(&sealed, passphrase)
}

fn io(e: std::io::Error) -> ArchiveError {
    ArchiveError::access(e.to_string())
}

/// Opens a new file that only the owner can read.
pub fn open_private(path: &Path) -> Result<fs::File, ArchiveError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|e| ArchiveError::access(format!("cannot write {}: {e}", path.display())))
}

/// Reads a passphrase from a file. Only its first line counts.
pub fn read_passphrase_file(path: &Path) -> Result<SecretString, ArchiveError> {
    let text = Zeroizing::new(
        fs::read_to_string(path)
            .map_err(|e| ArchiveError::access(format!("cannot read {}: {e}", path.display())))?,
    );
    let line = text.lines().next().unwrap_or("").to_string();
    if line.is_empty() {
        return Err(ArchiveError::invalid(format!(
            "{} holds no passphrase",
            path.display()
        )));
    }
    Ok(SecretString::from(line))
}
