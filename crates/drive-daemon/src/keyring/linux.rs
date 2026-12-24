//! The Secret Service of a Linux session.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use secret_service::blocking::{Collection, SecretService};
use secret_service::EncryptionType;
use zeroize::Zeroizing;

use super::{State, LABEL, PATIENCE, PROMPT};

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

/// Keeps a secret. It may ask the person to open the keyring.
pub fn put(entry: String, secret: Zeroizing<String>) -> Result<(), String> {
    with(PROMPT, move |c| {
        if c.is_locked().map_err(failed)? {
            c.unlock().map_err(failed)?;
        }
        c.create_item(
            LABEL,
            attributes(&entry),
            secret.as_bytes(),
            true,
            "text/plain",
        )
        .map_err(failed)?;
        Ok(())
    })
}

/// The secret of an entry. Without `prompt` a locked keyring is an error at
/// once.
pub fn get(entry: String, prompt: bool) -> Result<Zeroizing<Vec<u8>>, String> {
    with(if prompt { PROMPT } else { PATIENCE }, move |c| {
        if c.is_locked().map_err(failed)? {
            if !prompt {
                return Err("the keyring is locked".into());
            }
            c.unlock().map_err(failed)?;
        }
        let items = c.search_items(attributes(&entry)).map_err(failed)?;
        let item = items
            .first()
            .ok_or("the keyring no longer holds the key of this computer")?;
        item.get_secret().map(Zeroizing::new).map_err(failed)
    })
}

pub fn delete(entry: String) -> Result<(), String> {
    with(PATIENCE, move |c| {
        for item in c.search_items(attributes(&entry)).map_err(failed)? {
            item.delete().map_err(failed)?;
        }
        Ok(())
    })
}
