//! The Credential Manager of Windows. It keeps a secret sealed for the
//! account of the user, and is open for as long as that is signed in.

use drive_system::windows::secrets;
use zeroize::Zeroizing;

use super::{State, LABEL};

fn target(entry: &str) -> String {
    format!("Drive/{entry}")
}

fn failed(e: std::io::Error) -> String {
    format!("the Credential Manager: {e}")
}

/// Looks without a prompt.
pub fn state() -> State {
    match secrets::usable() {
        true => State::Open,
        false => State::None,
    }
}

pub fn put(entry: String, secret: Zeroizing<String>) -> Result<(), String> {
    secrets::put(&target(&entry), LABEL, secret.as_bytes()).map_err(failed)
}

pub fn get(entry: String, _: bool) -> Result<Zeroizing<Vec<u8>>, String> {
    match secrets::get(&target(&entry)).map(Zeroizing::new) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err("the Credential Manager no longer holds the key of this computer".into())
        }
        r => r.map_err(failed),
    }
}

pub fn delete(entry: String) -> Result<(), String> {
    secrets::delete(&target(&entry)).map_err(failed)
}
