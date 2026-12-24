//! The local state of one device: its keys, the keys of the vault scope and
//! its last verified head. It is sealed with a key derived from a local
//! unlock passphrase, as the lock and unlock rules require where no
//! platform keystore is in use. Where the sealed bytes live is the
//! platform's choice.

use age::secrecy::SecretString;
use drive_archive::crypto::{self, Identity, SigningKey};
use drive_archive::{ArchiveError, Digest, Id};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// The stages of vault creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecoveryStatus {
    /// The first revision is written; recovery is not ready.
    Created,
    /// The owner exported a kit; it has not been reopened.
    KitExported,
    /// The reopened kit passed the challenge and the reader round trip.
    RecoveryReady,
}

/// The keys of the vault scope in one access epoch, in the text form.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpochKeys {
    pub access_epoch: u64,
    pub scope_access: String,
    pub catalog_key: String,
}

/// A replacement of the recovery key that has not finished.
#[derive(Clone, Serialize, Deserialize)]
pub struct RecoveryChange {
    /// The recovery epoch of the new key.
    pub epoch: u64,
    /// The new key. The device keeps it until the old one is retired.
    pub identity: String,
    pub created_at: u64,
    /// The owner reopened the saved new kit.
    pub tested: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct DeviceState {
    pub vault_id: String,
    pub device_id: String,
    pub device_label: String,
    pub grant_id: String,
    pub scope_id: String,
    pub root_node: String,
    pub system_folder: String,
    pub access_epoch: u64,
    pub recovery_epoch: u64,
    pub recovery_recipient: String,
    pub trust_anchor: String,
    /// Secrets, hex or age text. They exist only in this encrypted file
    /// and in memory.
    pub owner_seed: String,
    pub device_seed: String,
    pub device_unwrap: String,
    pub scope_access: String,
    pub catalog_key: String,
    /// The keys of the epochs before `access_epoch`, oldest first. A state
    /// of an older client has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_epochs: Vec<EpochKeys>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_change: Option<RecoveryChange>,
    /// The continuations of the history that this device verified, by the
    /// digest of their revision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub continuations: Vec<String>,
    pub last_head_number: u64,
    pub last_head_digest: String,
    pub last_verified_at: u64,
    pub status: RecoveryStatus,
    pub probe_node: Option<String>,
}

pub struct Keys {
    /// The owner signing key. Only an owner device holds it; a paired
    /// device has none.
    pub owner: Option<SigningKey>,
    pub device: SigningKey,
    pub device_unwrap: Identity,
    /// The keys of the present access epoch, for everything new.
    pub scope_access: Identity,
    pub catalog: Identity,
    /// The epochs before: number, scope access key and catalog key.
    pub earlier: Vec<(u64, Identity, Identity)>,
}

impl DeviceState {
    pub fn keys(&self) -> Result<Keys, ArchiveError> {
        Ok(Keys {
            owner: if self.owner_seed.is_empty() {
                None
            } else {
                Some(SigningKey::from_seed(&seed(&self.owner_seed)?))
            },
            device: SigningKey::from_seed(&seed(&self.device_seed)?),
            device_unwrap: Identity::parse(&self.device_unwrap)?,
            scope_access: Identity::parse(&self.scope_access)?,
            catalog: Identity::parse(&self.catalog_key)?,
            earlier: self
                .earlier_epochs
                .iter()
                .map(|e| {
                    Ok((
                        e.access_epoch,
                        Identity::parse(&e.scope_access)?,
                        Identity::parse(&e.catalog_key)?,
                    ))
                })
                .collect::<Result<_, ArchiveError>>()?,
        })
    }

    /// The keys of every epoch, oldest first.
    pub fn epochs(&self) -> Vec<EpochKeys> {
        let mut all = self.earlier_epochs.clone();
        all.push(EpochKeys {
            access_epoch: self.access_epoch,
            scope_access: self.scope_access.clone(),
            catalog_key: self.catalog_key.clone(),
        });
        all
    }

    /// Adds the keys of an epoch. The highest epoch is the present one.
    pub fn add_epoch(&mut self, keys: EpochKeys) {
        let mut all = self.epochs();
        if all.iter().any(|e| e.access_epoch == keys.access_epoch) {
            return;
        }
        all.push(keys);
        all.sort_by_key(|e| e.access_epoch);
        let last = all.pop().expect("one epoch at least");
        self.access_epoch = last.access_epoch;
        self.scope_access = last.scope_access;
        self.catalog_key = last.catalog_key;
        self.earlier_epochs = all;
    }

    pub fn vault(&self) -> Id {
        Id::parse_hex(&self.vault_id).expect("state holds a valid vault id")
    }
    pub fn device(&self) -> Id {
        Id::parse_hex(&self.device_id).expect("state holds a valid device id")
    }
    pub fn scope(&self) -> Id {
        Id::parse_hex(&self.scope_id).expect("state holds a valid scope id")
    }
    pub fn root(&self) -> Id {
        Id::parse_hex(&self.root_node).expect("state holds a valid root id")
    }
    pub fn system(&self) -> Id {
        Id::parse_hex(&self.system_folder).expect("state holds a valid system folder id")
    }
    pub fn head_digest(&self) -> Digest {
        Digest::parse_hex(&self.last_head_digest).expect("state holds a valid digest")
    }

    /// The state sealed with the unlock passphrase.
    pub fn seal(&self, passphrase: SecretString, work_factor: Option<u8>) -> Vec<u8> {
        let json = Zeroizing::new(serde_json::to_vec(self).expect("state serializes"));
        crypto::seal_passphrase(&json, passphrase, work_factor)
    }

    /// Opens a sealed state.
    pub fn unseal(sealed: &[u8], passphrase: SecretString) -> Result<Self, ArchiveError> {
        let json = crypto::open_passphrase(sealed, passphrase, 1 << 20).map_err(|e| {
            if e.kind == drive_archive::error::ErrorKind::Unsupported {
                return e;
            }
            ArchiveError::wrong_key("the unlock passphrase does not open the device state")
        })?;
        serde_json::from_slice(&json)
            .map_err(|e| ArchiveError::malformed(format!("device state does not parse: {e}")))
    }
}

fn seed(text: &str) -> Result<[u8; 32], ArchiveError> {
    let bytes =
        Zeroizing::new(hex::decode(text).map_err(|_| ArchiveError::malformed("bad key seed"))?);
    bytes[..]
        .try_into()
        .map_err(|_| ArchiveError::malformed("bad key seed length"))
}
