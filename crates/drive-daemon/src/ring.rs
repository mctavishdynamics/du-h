//! The keys of the shared folders of this computer. They are apart from the
//! vault of the person: a removal from that vault takes nothing of them, and
//! a person can have shared folders and no vault of their own. The file is
//! sealed like a keystore, under the same unlock passphrase; the keystore of
//! the vault holds its key too, so that the keyring opens both.

use std::collections::BTreeMap;
use std::path::Path;

use age::secrecy::{ExposeSecret, SecretString};
use drive_archive::crypto::{self, Identity};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::keystore::{open_key, seal_key, Opener, SealedKey, Stored, FORMAT};
use crate::paths::write_private;

/// One shared folder.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Entry {
    /// What opens its keystore.
    pub key: String,
    /// Its name as last seen, for a computer without a network.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Folders {
    /// By vault identifier.
    pub folders: BTreeMap<String, Entry>,
}

pub(crate) struct Ring {
    key: Identity,
    sealed_key: Vec<u8>,
    contents: Folders,
}

fn read(path: &Path) -> Result<Stored, String> {
    let file = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let s: Stored = serde_json::from_slice(&file)
        .map_err(|e| format!("the keys of the shared folders do not parse: {e}"))?;
    if s.format != FORMAT {
        return Err(
            "a newer version wrote the keys of the shared folders; update the drive".into(),
        );
    }
    Ok(s)
}

/// To check a passphrase without opening anything.
pub(crate) fn sealed_key(path: &Path) -> Result<SealedKey, String> {
    Ok(SealedKey(read(path)?.key))
}

impl Ring {
    pub fn create(path: &Path, passphrase: SecretString) -> Result<Self, String> {
        let key = Identity::generate();
        let r = Self {
            sealed_key: seal_key(&key, passphrase),
            key,
            contents: Folders::default(),
        };
        r.save(path)?;
        Ok(r)
    }

    pub fn open(path: &Path, with: Opener) -> Result<Self, String> {
        let stored = read(path)?;
        let key = match with {
            Opener::Passphrase(p) => open_key(&stored.key, p)?,
            Opener::Key(k) => k,
        };
        let json = crypto::open(&stored.contents, &[&key], 1 << 24)
            .map_err(|_| "the key does not open the keys of the shared folders".to_string())?;
        Ok(Self {
            contents: serde_json::from_slice(&json)
                .map_err(|e| format!("the keys of the shared folders do not parse: {e}"))?,
            key,
            sealed_key: stored.key,
        })
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let json = Zeroizing::new(serde_json::to_vec(&self.contents).expect("it serializes"));
        let stored = Stored {
            format: FORMAT,
            key: self.sealed_key.clone(),
            contents: crypto::seal(&json, &[&self.key.recipient()]),
        };
        write_private(path, &serde_json::to_vec(&stored).expect("it serializes"))
    }

    pub fn folders(&self) -> &BTreeMap<String, Entry> {
        &self.contents.folders
    }

    /// Changes the entries and saves them; nothing changes when that fails.
    pub fn change(
        &mut self,
        path: &Path,
        f: impl FnOnce(&mut BTreeMap<String, Entry>),
    ) -> Result<(), String> {
        let before = self.contents.folders.clone();
        f(&mut self.contents.folders);
        self.save(path)
            .inspect_err(|_| self.contents.folders = before)
    }

    pub fn key(&self) -> &Identity {
        &self.key
    }

    pub fn key_text(&self) -> String {
        self.key.secret().expose_secret().to_string()
    }

    /// Seals everything under another passphrase and another key.
    pub fn reseal(&mut self, path: &Path, passphrase: SecretString) -> Result<(), String> {
        let key = Identity::generate();
        let next = Self {
            sealed_key: seal_key(&key, passphrase),
            key,
            contents: std::mem::take(&mut self.contents),
        };
        let saved = next.save(path);
        if saved.is_ok() {
            *self = next;
        } else {
            self.contents = next.contents;
        }
        saved
    }
}
