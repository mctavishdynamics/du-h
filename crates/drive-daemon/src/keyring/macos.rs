//! The login Keychain of macOS. An entry belongs to the program that made
//! it: another program, and this one after an update without a signature of
//! the same maker, makes the system ask the person.

use std::sync::mpsc;
use std::time::Duration;

use security_framework::os::macos::keychain::{SecKeychain, SecPreferencesDomain};
use zeroize::Zeroizing;

use super::{State, LABEL, PATIENCE, PROMPT};

/// `errSecItemNotFound`
const NOT_FOUND: i32 = -25300;
/// `errSecInteractionNotAllowed`
const LOCKED: i32 = -25308;

/// Talks to the Keychain on a thread of its own, because a question to the
/// person holds up the caller.
fn with<T: Send + 'static>(
    patience: Duration,
    f: impl FnOnce(SecKeychain) -> Result<T, security_framework::base::Error> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let login = SecKeychain::default_for_domain(SecPreferencesDomain::User);
        let _ = tx.send(login.and_then(f));
    });
    match rx.recv_timeout(patience) {
        Err(_) => Err("the Keychain did not answer".into()),
        Ok(Err(e)) if e.code() == NOT_FOUND => {
            Err("the Keychain no longer holds the key of this computer".into())
        }
        Ok(Err(e)) if e.code() == LOCKED => Err("the keyring is locked".into()),
        Ok(Err(e)) => Err(format!("the Keychain: {e}")),
        Ok(Ok(v)) => Ok(v),
    }
}

/// Looks without a prompt.
pub fn state() -> State {
    match with(PATIENCE, |_| Ok(())) {
        Ok(()) => State::Open,
        Err(_) => State::None,
    }
}

pub fn put(entry: String, secret: Zeroizing<String>) -> Result<(), String> {
    with(PROMPT, move |k| {
        k.set_generic_password(LABEL, &entry, secret.as_bytes())
    })
}

pub fn get(entry: String, prompt: bool) -> Result<Zeroizing<Vec<u8>>, String> {
    with(if prompt { PROMPT } else { PATIENCE }, move |k| {
        // Without a prompt the system refuses instead of asking.
        let _quiet = match prompt {
            true => None,
            false => Some(SecKeychain::disable_user_interaction()?),
        };
        let (secret, _) = k.find_generic_password(LABEL, &entry)?;
        Ok(Zeroizing::new(secret.to_vec()))
    })
}

pub fn delete(entry: String) -> Result<(), String> {
    with(PATIENCE, move |k| {
        let (_, item) = k.find_generic_password(LABEL, &entry)?;
        item.delete();
        Ok(())
    })
}
