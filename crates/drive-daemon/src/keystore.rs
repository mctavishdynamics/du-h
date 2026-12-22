//! The keystore of the device: without a Secret Service, the keys are kept
//! in a file encrypted with a key derived from the local unlock passphrase.
//! It holds the device state, the journal key that encrypts local metadata,
//! and the version keys of queued uploads.

use std::collections::BTreeMap;
use std::path::Path;

use age::secrecy::{ExposeSecret, SecretString};
use drive_archive::crypto::{self, Identity};
use drive_client::state::DeviceState;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::paths::write_private;

#[derive(Clone, Serialize, Deserialize)]
pub struct Contents {
    pub device: DeviceState,
    /// The age identity that encrypts the local metadata of the journal.
    pub journal_key: String,
    /// The version key of each upload job, by operation identifier.
    pub version_keys: BTreeMap<String, String>,
}

/// An unlocked keystore: the contents and the passphrase that seals them.
pub struct Unlocked {
    pub contents: Contents,
    passphrase: SecretString,
    work_factor: Option<u8>,
}

/// The scrypt work factor; tests may lower it.
pub fn work_factor() -> Option<u8> {
    std::env::var("DRIVE_TEST_KDF_LOG_N")
        .ok()
        .and_then(|v| v.parse().ok())
}

impl Unlocked {
    pub fn create(
        path: &Path,
        device: DeviceState,
        passphrase: SecretString,
    ) -> Result<Self, String> {
        let journal_key = Identity::generate();
        let u = Self {
            contents: Contents {
                device,
                journal_key: journal_key.secret().expose_secret().to_string(),
                version_keys: BTreeMap::new(),
            },
            passphrase,
            work_factor: work_factor(),
        };
        if path.exists() {
            return Err(format!(
                "{} exists; this device already holds a vault",
                path.display()
            ));
        }
        u.save(path)?;
        Ok(u)
    }

    pub fn open(path: &Path, passphrase: SecretString) -> Result<Self, String> {
        let sealed = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let json = crypto::open_passphrase(&sealed, passphrase.clone(), 1 << 24)
            .map_err(|_| "the unlock passphrase does not open the keystore".to_string())?;
        let contents: Contents = serde_json::from_slice(&json)
            .map_err(|e| format!("the keystore does not parse: {e}"))?;
        Ok(Self {
            contents,
            passphrase,
            work_factor: work_factor(),
        })
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = Zeroizing::new(serde_json::to_vec(&self.contents).expect("keystore serializes"));
        let sealed = crypto::seal_passphrase(&json, self.passphrase.clone(), self.work_factor);
        write_private(path, &sealed)
    }

    pub fn journal_key(&self) -> Result<Identity, String> {
        Identity::parse(&self.contents.journal_key).map_err(|e| e.message)
    }
}
