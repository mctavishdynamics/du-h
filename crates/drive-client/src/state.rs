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
    pub last_head_number: u64,
    pub last_head_digest: String,
    pub last_verified_at: u64,
    pub status: RecoveryStatus,
    pub probe_node: Option<String>,
    /// The keys of earlier access epochs, oldest first. They open what was
    /// written before a rotation.
    #[serde(default)]
    pub earlier_keys: Vec<EarlierKeys>,
}

/// The signature keeps out what others seal for the public unwrap key.
fn own_message(data: &[u8]) -> Zeroizing<Vec<u8>> {
    Zeroizing::new([b"drive-device-own/1\0", data].concat())
}

/// The vault keys of an access epoch that has ended.
#[derive(Clone, Serialize, Deserialize)]
pub struct EarlierKeys {
    pub access_epoch: u64,
    pub scope_access: String,
    pub catalog_key: String,
}

/// The vault keys of one access epoch.
pub struct EpochKeys {
    pub access_epoch: u64,
    pub scope_access: Identity,
    pub catalog: Identity,
}

pub struct Keys {
    /// The owner signing key. Only an owner device holds it; a paired
    /// device has none.
    pub owner: Option<SigningKey>,
    pub device: SigningKey,
    pub device_unwrap: Identity,
    pub scope_access: Identity,
    pub catalog: Identity,
    /// The keys of earlier access epochs, oldest first.
    pub earlier: Vec<EpochKeys>,
}

impl Keys {
    /// The catalog keys of every epoch, the current one first.
    pub fn catalogs(&self) -> Vec<&Identity> {
        std::iter::once(&self.catalog)
            .chain(self.earlier.iter().rev().map(|k| &k.catalog))
            .collect()
    }

    /// Seals bytes that only this device can read or make, such as its last
    /// verified head. They stay readable when the vault keys rotate.
    pub fn seal_own(&self, data: &[u8]) -> Vec<u8> {
        let mut signed = Zeroizing::new(self.device.sign(&own_message(data)).to_vec());
        signed.extend_from_slice(data);
        crypto::seal(&signed, &[&self.device_unwrap.recipient()])
    }

    /// Opens what `seal_own` sealed. Earlier versions sealed for the
    /// catalog key of the vault.
    pub fn open_own(&self, sealed: &[u8], limit: usize) -> crate::Result<Zeroizing<Vec<u8>>> {
        let Ok(plain) = crypto::open(sealed, &[&self.device_unwrap], limit + 64) else {
            return crypto::open(sealed, &self.catalogs(), limit);
        };
        let (signature, data) = plain
            .split_first_chunk::<64>()
            .ok_or_else(|| ArchiveError::malformed("the sealed state of this device"))?;
        crypto::verify(&self.device.public(), &own_message(data), signature)?;
        Ok(Zeroizing::new(data.to_vec()))
    }

    /// The scope access keys of every epoch, the current one first.
    pub fn scope_accesses(&self) -> Vec<&Identity> {
        std::iter::once(&self.scope_access)
            .chain(self.earlier.iter().rev().map(|k| &k.scope_access))
            .collect()
    }
}

impl DeviceState {
    /// Takes the keys of a new access epoch and keeps the present ones as
    /// the keys of an earlier epoch.
    pub fn rotate_to(&mut self, new: &EpochKeys) {
        self.earlier_keys.push(EarlierKeys {
            access_epoch: self.access_epoch,
            scope_access: std::mem::replace(&mut self.scope_access, key_text(&new.scope_access)),
            catalog_key: std::mem::replace(&mut self.catalog_key, key_text(&new.catalog)),
        });
        self.access_epoch = new.access_epoch;
    }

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
                .earlier_keys
                .iter()
                .map(|k| {
                    Ok(EpochKeys {
                        access_epoch: k.access_epoch,
                        scope_access: Identity::parse(&k.scope_access)?,
                        catalog: Identity::parse(&k.catalog_key)?,
                    })
                })
                .collect::<Result<_, ArchiveError>>()?,
        })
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
        let json = crypto::open_passphrase(sealed, passphrase, 1 << 20).map_err(|_| {
            ArchiveError::wrong_key("the unlock passphrase does not open the device state")
        })?;
        serde_json::from_slice(&json)
            .map_err(|e| ArchiveError::malformed(format!("device state does not parse: {e}")))
    }
}

/// The secret text of a key, for the sealed state.
pub(crate) fn key_text(key: &Identity) -> String {
    age::secrecy::ExposeSecret::expose_secret(&key.secret()).to_string()
}

fn seed(text: &str) -> Result<[u8; 32], ArchiveError> {
    let bytes =
        Zeroizing::new(hex::decode(text).map_err(|_| ArchiveError::malformed("bad key seed"))?);
    bytes[..]
        .try_into()
        .map_err(|_| ArchiveError::malformed("bad key seed length"))
}
