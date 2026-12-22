//! The local state of one device: its keys, the keys of the vault scope and
//! its last verified head. The file is encrypted with a key derived from a
//! local unlock passphrase, as the lock and unlock rules require where no
//! platform keystore is in use.

use std::fs;
use std::io::Write;
use std::path::Path;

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

#[derive(Serialize, Deserialize)]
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
}

pub struct Keys {
    pub owner: SigningKey,
    pub device: SigningKey,
    pub device_unwrap: Identity,
    pub scope_access: Identity,
    pub catalog: Identity,
}

impl DeviceState {
    pub fn keys(&self) -> Result<Keys, ArchiveError> {
        Ok(Keys {
            owner: SigningKey::from_seed(&seed(&self.owner_seed)?),
            device: SigningKey::from_seed(&seed(&self.device_seed)?),
            device_unwrap: Identity::parse(&self.device_unwrap)?,
            scope_access: Identity::parse(&self.scope_access)?,
            catalog: Identity::parse(&self.catalog_key)?,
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

    pub fn save(
        &self,
        path: &Path,
        passphrase: SecretString,
        work_factor: Option<u8>,
    ) -> Result<(), ArchiveError> {
        let json = Zeroizing::new(serde_json::to_vec(self).expect("state serializes"));
        let sealed = crypto::seal_passphrase(&json, passphrase, work_factor);
        let tmp = path.with_extension("tmp");
        let mut file = open_private(&tmp)?;
        file.write_all(&sealed).map_err(io)?;
        file.sync_all().map_err(io)?;
        fs::rename(&tmp, path).map_err(io)?;
        Ok(())
    }

    pub fn load(path: &Path, passphrase: SecretString) -> Result<Self, ArchiveError> {
        let sealed = fs::read(path).map_err(|e| {
            ArchiveError::access(format!("cannot read device state {}: {e}", path.display()))
        })?;
        let json = crypto::open_passphrase(&sealed, passphrase, 1 << 20).map_err(|_| {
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

fn io(e: std::io::Error) -> ArchiveError {
    ArchiveError::access(e.to_string())
}

/// Opens a new file that only the owner can read.
pub fn open_private(path: &Path) -> Result<fs::File, ArchiveError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|e| ArchiveError::access(format!("cannot write {}: {e}", path.display())))
}

/// Reads a passphrase from a file. Only its first line counts.
pub fn read_passphrase_file(path: &Path) -> Result<SecretString, ArchiveError> {
    let text = Zeroizing::new(
        fs::read_to_string(path)
            .map_err(|e| ArchiveError::access(format!("cannot read {}: {e}", path.display())))?,
    );
    let line = text.lines().next().unwrap_or("").to_string();
    if line.is_empty() {
        return Err(ArchiveError::invalid(format!(
            "{} holds no passphrase",
            path.display()
        )));
    }
    Ok(SecretString::from(line))
}
