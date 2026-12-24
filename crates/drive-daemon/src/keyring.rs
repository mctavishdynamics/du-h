//! The keyring of the session: the Secret Service on Linux, the Keychain on
//! macOS and the Credential Manager on Windows. The keystore stays sealed
//! under the unlock passphrase. For unlocking without it, a second file
//! holds the key of the keystore sealed for a random key, and only the
//! keyring holds that one: neither the file nor the keyring opens the
//! keystore alone. The passphrase itself is kept nowhere.

use std::path::Path;
#[cfg(not(windows))]
use std::time::Duration;

use age::secrecy::{ExposeSecret, SecretString};
use drive_archive::crypto::{self, Identity};
use drive_archive::Id;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::keystore::Opener;
use crate::paths::write_private;

#[cfg(target_os = "linux")]
#[path = "keyring/linux.rs"]
mod store;
#[cfg(target_os = "macos")]
#[path = "keyring/macos.rs"]
mod store;
#[cfg(windows)]
#[path = "keyring/windows.rs"]
mod store;

pub use store::state;

/// What the person reads who looks into the keyring.
const LABEL: &str = "Drive: unlocks the keys of this computer";

/// A keyring that does not answer never holds up the daemon.
#[cfg(not(windows))]
const PATIENCE: Duration = Duration::from_secs(10);
/// While the person may have to answer a prompt of the keyring.
#[cfg(not(windows))]
const PROMPT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Open,
    Locked,
    /// No keyring runs in this session.
    None,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Locked => "locked",
            State::None => "none",
        }
    }
}

/// The file beside the keystore.
#[derive(Serialize, Deserialize)]
struct Kept {
    /// Names the entry of this keystore in the keyring.
    entry: String,
    /// What opens the keystore, sealed for the key in the keyring, in hex.
    sealed: String,
    /// It is the key of the keystore. Older versions kept the passphrase.
    #[serde(default)]
    key: bool,
}

/// Lets the keyring unlock this keystore. It may ask the person to open
/// the keyring.
pub fn keep(file: &Path, keystore: &Identity) -> Result<(), String> {
    let key = Identity::generate();
    let entry = Id::random().hex();
    let kept = Kept {
        entry: entry.clone(),
        sealed: hex::encode(crypto::seal(
            keystore.secret().expose_secret().as_bytes(),
            &[&key.recipient()],
        )),
        key: true,
    };
    let secret = Zeroizing::new(key.secret().expose_secret().to_string());
    store::put(entry, secret)?;
    // An entry of an earlier file is of no use any more.
    let old = read(file).ok();
    write_private(file, &serde_json::to_vec(&kept).expect("kept serializes"))?;
    if let Some(old) = old {
        let _ = store::delete(old.entry);
    }
    Ok(())
}

/// What opens the keystore, from the file and the keyring together. Without
/// `prompt` a locked keyring is an error at once.
pub fn opener(file: &Path, prompt: bool) -> Result<Opener, String> {
    let kept = read(file)?;
    let (is_key, sealed, entry) = (kept.key, kept.sealed, kept.entry);
    let secret = store::get(entry, prompt)?;
    unseal(is_key, &sealed, &secret)
}

/// Opens what the file holds with the key that the keyring gave.
fn unseal(is_key: bool, sealed: &str, secret: &[u8]) -> Result<Opener, String> {
    let broken = "the entry in the keyring does not fit this computer";
    let key = std::str::from_utf8(secret)
        .ok()
        .and_then(|s| Identity::parse(s).ok())
        .ok_or(broken)?;
    let sealed = hex::decode(sealed).map_err(|_| broken)?;
    let plain = Zeroizing::new(crypto::open(&sealed, &[&key], 1 << 16).map_err(|_| broken)?);
    let text = std::str::from_utf8(&plain).map_err(|_| broken)?;
    if is_key {
        let key = Identity::parse(text).map_err(|_| broken)?;
        return Ok(Opener::Key(key));
    }
    Ok(Opener::Passphrase(SecretString::from(text.to_string())))
}

/// Only the passphrase unlocks from now on. The file goes first: without
/// it, an entry that the keyring still holds opens nothing.
pub fn forget(file: &Path) -> Result<(), String> {
    let Ok(kept) = read(file) else {
        return Ok(());
    };
    std::fs::remove_file(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let _ = store::delete(kept.entry);
    Ok(())
}

fn read(file: &Path) -> Result<Kept, String> {
    let text = std::fs::read(file)
        .map_err(|_| "the keyring does not unlock this computer; turn it on first".to_string())?;
    serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of an older version holds the passphrase and still unlocks.
    #[test]
    fn a_kept_passphrase_of_an_older_version_still_opens() {
        let key = Identity::generate();
        let sealed = hex::encode(crypto::seal(b"a passphrase", &[&key.recipient()]));
        let kept: Kept =
            serde_json::from_str(&format!(r#"{{"entry":"e","sealed":"{sealed}"}}"#)).unwrap();
        let secret = key.secret();
        let secret = secret.expose_secret().as_bytes();
        match unseal(kept.key, &kept.sealed, secret).unwrap() {
            Opener::Passphrase(p) => assert_eq!(p.expose_secret(), "a passphrase"),
            Opener::Key(_) => panic!("no key was kept"),
        }
    }
}
