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
    /// The independent read paths that the owner gave, by name. They are
    /// never sent to the service.
    #[serde(default)]
    pub access_paths: BTreeMap<String, AccessPath>,
    /// The last check of each read path, by name.
    #[serde(default)]
    pub access_checks: BTreeMap<String, AccessCheck>,
}

/// A read path to a recovery root that does not go through the service.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessPath {
    /// A directory, or s3://bucket/prefix.
    pub source: String,
    pub endpoint: Option<String>,
    pub region: Option<String>,
    pub virtual_hosted: bool,
    pub access_key: Option<String>,
    pub secret_key: Option<String>,
    /// The storage target of the service that this root copies, when known.
    pub target_id: Option<String>,
}

/// The result of one access check.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessCheck {
    /// Unix seconds.
    pub at: u64,
    pub passed: bool,
    pub root_head: u64,
    pub covered: u64,
    pub sampled: u64,
    pub missing: usize,
    pub damaged: Vec<String>,
    pub problem: Option<String>,
    /// The target that the service recorded the confirmation for.
    pub confirmed_target: Option<String>,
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
                access_paths: BTreeMap::new(),
                access_checks: BTreeMap::new(),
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
        let json = crypto::open_passphrase(&sealed, passphrase.clone(), 1 << 24).map_err(|e| {
            match e.kind {
                drive_archive::error::ErrorKind::Unsupported => e.message,
                _ => "the unlock passphrase does not open the keystore".to_string(),
            }
        })?;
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

    pub(crate) fn passphrase(&self) -> &SecretString {
        &self.passphrase
    }

    pub fn journal_key(&self) -> Result<Identity, String> {
        Identity::parse(&self.contents.journal_key).map_err(|e| e.message)
    }
}
