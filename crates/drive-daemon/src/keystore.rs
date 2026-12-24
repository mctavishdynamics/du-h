//! The keystore of the device: without a Secret Service, the keys are kept
//! in a file that only the local unlock passphrase opens. The passphrase
//! opens a random key, and that key seals the contents: deriving a key from
//! the passphrase is slow on purpose, and only unlocking needs it. The
//! contents are the device state, the journal key that encrypts local
//! metadata, and the version keys of queued uploads.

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
    /// The first recovery kit, until a saved file of it passed the test, so
    /// that a lost file never leaves a vault that can have no kit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<UntestedKit>,
    /// The key that opens the keys of the shared folders of this computer,
    /// which are kept apart from this vault; see `ring`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ring: Option<String>,
    /// The last recovery drill of the owner. It can name files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drill: Option<crate::drill::Drill>,
}

/// A recovery kit that nobody proved yet.
#[derive(Clone, Serialize, Deserialize)]
pub struct UntestedKit {
    /// The kit as a file without a passphrase.
    pub text: String,
    /// The owner chose a passphrase for the file, so no file goes without.
    pub protected: bool,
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

/// The file. Older versions wrote the contents sealed directly with the
/// passphrase; such a file opens, and the first unlock writes it anew.
#[derive(Serialize, Deserialize)]
pub(crate) struct Stored {
    pub format: u32,
    /// The key of the keystore, sealed with the passphrase.
    #[serde(with = "drive_protocol::b64")]
    pub key: Vec<u8>,
    /// The contents, sealed for that key.
    #[serde(with = "drive_protocol::b64")]
    pub contents: Vec<u8>,
}

pub(crate) const FORMAT: u32 = 2;

/// What opens the keystore.
pub enum Opener {
    Passphrase(SecretString),
    /// The key itself, as the keyring of the session keeps it.
    Key(Identity),
}

/// What a new keystore is made for.
#[derive(Clone)]
pub enum Under {
    Passphrase(SecretString),
    /// Its key is kept elsewhere, and no passphrase opens the file: the
    /// keystore of a shared folder, whose key is in the ring.
    Key(String),
}

pub struct SealedKey(pub(crate) Vec<u8>);

impl SealedKey {
    pub fn check(&self, passphrase: SecretString) -> Result<(), String> {
        open_key(&self.0, passphrase).map(|_| ())
    }
}

/// A new key under a new passphrase. Making it is slow.
pub struct NewKey {
    key: Identity,
    sealed: Vec<u8>,
}

impl NewKey {
    pub fn under(passphrase: SecretString) -> Self {
        let key = Identity::generate();
        Self {
            sealed: seal_key(&key, passphrase),
            key,
        }
    }
}

/// An unlocked keystore: the contents and the key that seals them.
pub struct Unlocked {
    pub contents: Contents,
    key: Identity,
    /// The key as the passphrase seals it, unchanged by a save.
    sealed_key: Vec<u8>,
}

/// A lower scrypt cost for tests; without it the fixed one counts.
pub fn work_factor() -> Option<u8> {
    crate::hook!("DRIVE_TEST_KDF_LOG_N").and_then(|v| v.parse().ok())
}

pub(crate) fn seal_key(key: &Identity, passphrase: SecretString) -> Vec<u8> {
    crypto::seal_passphrase(
        key.secret().expose_secret().as_bytes(),
        passphrase,
        work_factor(),
    )
}

/// Why a passphrase does not open the keystore: one that asks for too much
/// work is not a wrong one.
fn refused(e: drive_archive::ArchiveError) -> String {
    match e.kind {
        drive_archive::ErrorKind::Unsupported => e.message,
        _ => "the unlock passphrase does not open the keystore".into(),
    }
}

pub(crate) fn open_key(sealed: &[u8], passphrase: SecretString) -> Result<Identity, String> {
    let text = crypto::open_passphrase(sealed, passphrase, 1 << 10).map_err(refused)?;
    std::str::from_utf8(&text)
        .ok()
        .and_then(|t| Identity::parse(t).ok())
        .ok_or_else(|| "the key of the keystore does not parse".into())
}

fn parse(json: &[u8]) -> Result<Contents, String> {
    serde_json::from_slice(json).map_err(|e| format!("the keystore does not parse: {e}"))
}

impl Unlocked {
    pub fn create(path: &Path, device: DeviceState, under: Under) -> Result<Self, String> {
        if path.exists() {
            return Err(format!(
                "{} exists; this device already holds a vault",
                path.display()
            ));
        }
        let journal_key = Identity::generate();
        let (key, sealed_key) = match under {
            Under::Passphrase(p) => {
                let key = Identity::generate();
                let sealed = seal_key(&key, p);
                (key, sealed)
            }
            Under::Key(text) => (Identity::parse(&text).map_err(|e| e.message)?, Vec::new()),
        };
        let u = Self {
            contents: Contents {
                device,
                journal_key: journal_key.secret().expose_secret().to_string(),
                version_keys: BTreeMap::new(),
                access_paths: BTreeMap::new(),
                access_checks: BTreeMap::new(),
                kit: None,
                ring: None,
                drill: None,
            },
            sealed_key,
            key,
        };
        u.save(path)?;
        Ok(u)
    }

    pub fn open(path: &Path, with: Opener) -> Result<Self, String> {
        let file = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let Ok(stored) = serde_json::from_slice::<Stored>(&file) else {
            return Self::open_first_form(path, &file, with);
        };
        if stored.format != FORMAT {
            return Err("a newer version wrote the keystore; update the drive".into());
        }
        let key = match with {
            Opener::Passphrase(p) => open_key(&stored.key, p)?,
            Opener::Key(k) => k,
        };
        let json = crypto::open(&stored.contents, &[&key], 1 << 24)
            .map_err(|_| "the key does not open the keystore".to_string())?;
        Ok(Self {
            contents: parse(&json)?,
            key,
            sealed_key: stored.key,
        })
    }

    fn open_first_form(path: &Path, file: &[u8], with: Opener) -> Result<Self, String> {
        let Opener::Passphrase(passphrase) = with else {
            return Err("the key does not open the keystore".into());
        };
        let json = crypto::open_passphrase(file, passphrase.clone(), 1 << 24).map_err(refused)?;
        let key = Identity::generate();
        let u = Self {
            contents: parse(&json)?,
            sealed_key: seal_key(&key, passphrase),
            key,
        };
        // The file as it was still opens when it cannot be written now.
        if let Err(e) = u.save(path) {
            eprintln!("the keystore keeps its first form for now: {e}");
        }
        Ok(u)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = Zeroizing::new(serde_json::to_vec(&self.contents).expect("keystore serializes"));
        let stored = Stored {
            format: FORMAT,
            key: self.sealed_key.clone(),
            contents: crypto::seal(&json, &[&self.key.recipient()]),
        };
        write_private(
            path,
            &serde_json::to_vec(&stored).expect("keystore serializes"),
        )
    }

    /// Takes the state of the device and saves it when it says something
    /// new. That the same head was verified again is not new.
    pub fn keep_device(&mut self, path: &Path, state: &DeviceState) -> Result<(), String> {
        let facts = |s: &DeviceState| {
            let mut v = serde_json::to_value(s).expect("state serializes");
            v["last_verified_at"] = 0.into();
            v
        };
        if facts(&self.contents.device) == facts(state) {
            return Ok(());
        }
        let before = std::mem::replace(&mut self.contents.device, state.clone());
        self.save(path)
            .inspect_err(|_| self.contents.device = before)
    }

    /// The key as the passphrase seals it, to check a passphrase beside
    /// other work.
    pub fn sealed_key(&self) -> SealedKey {
        SealedKey(self.sealed_key.clone())
    }

    /// Seals everything with another key from the next save on: an older
    /// copy of the file with the old passphrase does not open that one.
    /// Returns the former one.
    pub fn replace_key(&mut self, new: NewKey) -> NewKey {
        NewKey {
            key: std::mem::replace(&mut self.key, new.key),
            sealed: std::mem::replace(&mut self.sealed_key, new.sealed),
        }
    }

    /// The key that opens the file, for the keyring of the session.
    pub(crate) fn key(&self) -> &Identity {
        &self.key
    }

    pub fn journal_key(&self) -> Result<Identity, String> {
        Identity::parse(&self.contents.journal_key).map_err(|e| e.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> DeviceState {
        let store = drive_client::store::MemoryStore::new("memory");
        drive_client::create_vault(&store, "test", || 1)
            .unwrap()
            .state
    }

    fn pass(s: &str) -> SecretString {
        SecretString::from(s.to_string())
    }

    fn file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("drive-keys-{}", drive_archive::Id::random()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    /// The first form opens, is written anew once, and then opens in the
    /// new form with the same passphrase only.
    #[test]
    fn a_keystore_in_the_first_form_opens_and_is_written_anew() {
        let path = file("keystore.sealed");
        let first = Contents {
            device: device(),
            journal_key: Identity::generate().secret().expose_secret().to_string(),
            version_keys: BTreeMap::from([("op".into(), "key".into())]),
            access_paths: BTreeMap::new(),
            access_checks: BTreeMap::new(),
            kit: None,
            ring: None,
            drill: None,
        };
        let json = serde_json::to_vec(&first).unwrap();
        std::fs::write(&path, crypto::seal_passphrase(&json, pass("old"), Some(10))).unwrap();
        assert!(Unlocked::open(&path, Opener::Passphrase(pass("wrong"))).is_err());
        let u = Unlocked::open(&path, Opener::Passphrase(pass("old"))).unwrap();
        assert_eq!(serde_json::to_vec(&u.contents).unwrap(), json);
        assert!(serde_json::from_slice::<Stored>(&std::fs::read(&path).unwrap()).is_ok());
        let again = Unlocked::open(&path, Opener::Passphrase(pass("old"))).unwrap();
        assert_eq!(serde_json::to_vec(&again.contents).unwrap(), json);
        assert!(Unlocked::open(&path, Opener::Passphrase(pass("wrong"))).is_err());
        let key = Identity::parse(u.key().secret().expose_secret()).unwrap();
        assert!(Unlocked::open(&path, Opener::Key(key)).is_ok());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_new_passphrase_replaces_the_old_one_and_saves_are_fast() {
        let path = file("keystore.sealed");
        let mut u = Unlocked::create(&path, device(), Under::Passphrase(pass("one"))).unwrap();
        let start = std::time::Instant::now();
        for _ in 0..20 {
            u.save(&path).unwrap();
        }
        assert!(start.elapsed().as_millis() < 1000, "{:?}", start.elapsed());
        let old_key = Identity::parse(u.key().secret().expose_secret()).unwrap();
        assert!(u.sealed_key().check(pass("two")).is_err());
        u.sealed_key().check(pass("one")).unwrap();
        u.replace_key(NewKey::under(pass("two")));
        u.save(&path).unwrap();
        assert!(Unlocked::open(&path, Opener::Passphrase(pass("one"))).is_err());
        assert!(Unlocked::open(&path, Opener::Key(old_key)).is_err());
        Unlocked::open(&path, Opener::Passphrase(pass("two"))).unwrap();
        // The same head verified again writes nothing.
        let at = std::fs::metadata(&path).unwrap().modified().unwrap();
        let mut state = u.contents.device.clone();
        state.last_verified_at += 100;
        u.keep_device(&path, &state).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), at);
        state.last_head_number += 1;
        u.keep_device(&path, &state).unwrap();
        let read = Unlocked::open(&path, Opener::Passphrase(pass("two"))).unwrap();
        assert_eq!(read.contents.device.last_head_number, 2);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
