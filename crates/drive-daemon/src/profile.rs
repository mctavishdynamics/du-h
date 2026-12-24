//! The choice of a deployment profile on this computer; see
//! [`drive_remote::profile`]. Whether a way to the storage without the
//! service exists comes from the checks of this device alone.

use std::path::Path;

use drive_remote::profile;
use drive_remote::RemoteStore;
use serde_json::Value;

use crate::daemon::{Daemon, Settings};

/// The deployment that a new vault begins with.
pub struct Chosen<'a> {
    pub id: &'a str,
    pub agreed: bool,
}

pub(crate) fn kinds(remote: &RemoteStore) -> Result<Vec<String>, String> {
    use drive_client::Store;
    let places = remote.locations().map_err(|e| e.message)?;
    Ok(places.into_iter().map(|(kind, _)| kind).collect())
}

impl Daemon {
    fn is_independent(&self) -> bool {
        self.independent_status()["covered"].is_u64()
    }

    /// What can be chosen for a vault that is still to be made at a service.
    pub fn profiles(&self, service: &str, token_file: &Path) -> Result<Value, String> {
        crate::account::private_address(service)?;
        let settings = Settings {
            service: service.into(),
            token_file: token_file.into(),
            vault: String::new(),
        };
        Ok(profile::offer(&kinds(&Self::remote(&settings, None)?)?))
    }

    /// The choice of the vault here, beside what is known about it.
    pub fn profile(&self) -> Result<Value, String> {
        // Another device may have chosen since: the history is read again.
        let (choice, kinds) = self.reading(|s, remote| {
            let choice = profile::choice(s).map_err(|e| e.message)?;
            Ok((choice, kinds(remote)?))
        })?;
        Ok(profile::standing(&choice, &kinds, self.is_independent()))
    }

    pub fn set_profile(&self, chosen: &Chosen) -> Result<Value, String> {
        let kinds = kinds(&self.device_remote()?)?;
        let independent = self.is_independent();
        self.owner_session(|s, _| {
            profile::set(s, chosen.id, chosen.agreed, &kinds, independent).map_err(|e| e.message)
        })?;
        self.profile()
    }
}
