//! The Secret Service of the desktop session. The keystore stays sealed
//! under the unlock passphrase. For unlocking without it, a second file
//! holds the passphrase sealed for a random key, and only the keyring holds
//! that key: neither the file nor the keyring opens the keystore alone.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use age::secrecy::{ExposeSecret, SecretString};
use drive_archive::crypto::{self, Identity};
use drive_archive::Id;
use secret_service::blocking::{Collection, SecretService};
use secret_service::EncryptionType;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::paths::write_private;

/// A keyring that does not answer never holds up the daemon.
const PATIENCE: Duration = Duration::from_secs(10);
/// While the person may have to answer a prompt of the keyring.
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
    /// The passphrase, sealed for the key in the keyring, in hex.
    sealed: String,
}

fn attributes(entry: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", "drive"), ("entry", entry)])
}

/// Talks to the default collection on a thread of its own, so that a
/// keyring that hangs costs one thread and not the daemon.
fn with<T: Send + 'static>(
    patience: Duration,
    f: impl FnOnce(&Collection) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| {
            let none = |_| "no keyring runs in this session".to_string();
            // The session with the keyring is encrypted.
            let service = SecretService::connect(EncryptionType::Dh).map_err(none)?;
            let collection = service.get_default_collection().map_err(none)?;
            f(&collection)
        })();
        let _ = tx.send(result);
    });
    rx.recv_timeout(patience)
        .map_err(|_| "the keyring did not answer".to_string())?
}

fn failed(e: secret_service::Error) -> String {
    match e {
        secret_service::Error::Prompt => "the keyring stayed locked".into(),
        e => format!("the keyring: {e}"),
    }
}

/// Looks without a prompt.
pub fn state() -> State {
    match with(PATIENCE, |c| c.is_locked().map_err(failed)) {
        Ok(true) => State::Locked,
        Ok(false) => State::Open,
        Err(_) => State::None,
    }
}

/// Lets the keyring unlock this keystore. It may ask the person to open
/// the keyring.
pub fn keep(file: &Path, passphrase: &SecretString) -> Result<(), String> {
    let key = Identity::generate();
    let entry = Id::random().hex();
    let kept = Kept {
        entry: entry.clone(),
        sealed: hex::encode(crypto::seal(
            passphrase.expose_secret().as_bytes(),
            &[&key.recipient()],
        )),
    };
    let secret = Zeroizing::new(key.secret().expose_secret().to_string());
    with(PROMPT, move |c| {
        if c.is_locked().map_err(failed)? {
            c.unlock().map_err(failed)?;
        }
        c.create_item(
            "Drive: unlocks the keys of this computer",
            attributes(&entry),
            secret.as_bytes(),
            true,
            "text/plain",
        )
        .map_err(failed)?;
        Ok(())
    })?;
    // An entry of an earlier file is of no use any more.
    let old = read(file).ok();
    write_private(file, &serde_json::to_vec(&kept).expect("kept serializes"))?;
    if let Some(old) = old {
        let _ = delete(old.entry);
    }
    Ok(())
}

/// The passphrase, from the file and the keyring together. Without
/// `prompt` a locked keyring is an error at once.
pub fn passphrase(file: &Path, prompt: bool) -> Result<SecretString, String> {
    let kept = read(file)?;
    let secret = with(if prompt { PROMPT } else { PATIENCE }, move |c| {
        if c.is_locked().map_err(failed)? {
            if !prompt {
                return Err("the keyring is locked".into());
            }
            c.unlock().map_err(failed)?;
        }
        let items = c.search_items(attributes(&kept.entry)).map_err(failed)?;
        let item = items
            .first()
            .ok_or("the keyring no longer holds the key of this computer")?;
        item.get_secret().map(Zeroizing::new).map_err(failed)
    })?;
    let broken = "the entry in the keyring does not fit this computer";
    let key = std::str::from_utf8(&secret)
        .ok()
        .and_then(|s| Identity::parse(s).ok())
        .ok_or(broken)?;
    let sealed = hex::decode(&read(file)?.sealed).map_err(|_| broken)?;
    let plain = Zeroizing::new(crypto::open(&sealed, &[&key], 1 << 16).map_err(|_| broken)?);
    let text = std::str::from_utf8(&plain).map_err(|_| broken)?;
    Ok(SecretString::from(text.to_string()))
}

/// Only the passphrase unlocks from now on. The file goes first: without
/// it, an entry that the keyring still holds opens nothing.
pub fn forget(file: &Path) -> Result<(), String> {
    let Ok(kept) = read(file) else {
        return Ok(());
    };
    std::fs::remove_file(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let _ = delete(kept.entry);
    Ok(())
}

fn delete(entry: String) -> Result<(), String> {
    with(PATIENCE, move |c| {
        for item in c.search_items(attributes(&entry)).map_err(failed)? {
            item.delete().map_err(failed)?;
        }
        Ok(())
    })
}

fn read(file: &Path) -> Result<Kept, String> {
    let text = std::fs::read(file)
        .map_err(|_| "the keyring does not unlock this computer; turn it on first".to_string())?;
    serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", file.display()))
}
