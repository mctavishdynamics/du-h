//! The local state of one device: its keys, the keys of the vault scope and
//! its last verified head. It is sealed with a key derived from a local
//! unlock passphrase, as the lock and unlock rules require where no
//! platform keystore is in use. Where the sealed bytes live is the
//! platform's choice.

use std::sync::Arc;

use crate::view::TRASH_DAYS;
use age::secrecy::SecretString;
use drive_archive::crypto::{self, Identity, SigningKey};
use drive_archive::{ArchiveError, Digest, Id};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// The text of a private key. Copies share one place in memory, which is
/// overwritten when the last of them goes. It is stored as a plain string,
/// and `Debug` does not show it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(Arc<Zeroizing<String>>);

impl From<String> for Secret {
    fn from(text: String) -> Self {
        Self(Arc::new(Zeroizing::new(text)))
    }
}

impl std::ops::Deref for Secret {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Secret")
    }
}

impl Serialize for Secret {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self)
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self::from)
    }
}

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
    pub scope_access: Secret,
    pub catalog_key: Secret,
}

/// Keys that a device makes, and saves, before the revision that needs them.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct NextKeys {
    /// The number of the epoch that they are for.
    pub access_epoch: u64,
    pub scope_access: Secret,
    pub catalog_key: Secret,
    pub owner_seed: Secret,
}

/// A grant of the history that this device verified. With these it knows a
/// removed device again when the store no longer shows the removal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownGrant {
    pub grant_id: String,
    pub device_id: String,
    /// The grant holds manage.
    pub owner: bool,
    pub revoked: bool,
}

/// The most keys of no present use that a state keeps.
const SET_ASIDE: usize = 64;

/// A replacement of the recovery key that has not finished.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct RecoveryChange {
    /// The recovery epoch of the new key.
    pub epoch: u64,
    /// The new key. The device keeps it until the old one is retired.
    pub identity: Secret,
    pub created_at: u64,
    /// The owner reopened the saved new kit.
    pub tested: bool,
}

/// A verified head and the time at which this device saw it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenHead {
    pub number: u64,
    pub digest: String,
    pub at: u64,
}

const DAY: u64 = 86400;

impl DeviceState {
    /// Keeps a head. A day after the newest one was kept, it becomes the
    /// head of an earlier day.
    pub(crate) fn see(&mut self, head: SeenHead) {
        let seen = &mut self.seen_heads;
        match seen.last() {
            // The clock was wrong then or is now: the day starts again.
            Some(last) if head.at < last.at => {
                seen.pop();
            }
            Some(last) if head.at - last.at < DAY => return,
            _ => {}
        }
        seen.push(head);
        // One head from before the trash period stays, to tell what is older,
        // and always the head of an earlier day.
        let now = seen.last().map_or(0, |h| h.at);
        let old = seen.partition_point(|h| now.saturating_sub(h.at) > TRASH_DAYS * DAY);
        let extra = old.saturating_sub(1).min(seen.len().saturating_sub(2));
        seen.drain(..extra);
    }

    /// The newest head that this device saw at least a day before `now`.
    pub fn seen_a_day_ago(&self, now: u64) -> Option<&SeenHead> {
        let mut seen = self.seen_heads.iter().rev();
        seen.find(|h| now.saturating_sub(h.at) >= DAY)
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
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
    pub owner_seed: Secret,
    pub device_seed: Secret,
    pub device_unwrap: Secret,
    pub scope_access: Secret,
    pub catalog_key: Secret,
    /// The keys of the epochs before `access_epoch`, oldest first. A state
    /// of an older client has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier_epochs: Vec<EpochKeys>,
    /// Keys that no revision of the present history proves: those of a
    /// revision whose answer was lost, or of a history that was given up.
    /// They are used again when the history shows them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set_aside: Vec<EpochKeys>,
    /// Owner signing keys other than `owner_seed`, for the same reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_owner_seeds: Vec<Secret>,
    /// Keys for the next access epoch, made by [`crate::Session::prepare_keys`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_keys: Option<NextKeys>,
    /// The grants at the last verified head. A state of an older client has
    /// none until it verified a head.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<Vec<KnownGrant>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_change: Option<RecoveryChange>,
    /// The continuations of the history that this device verified, by the
    /// digest of their revision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub continuations: Vec<String>,
    /// Heads that this device verified, at least a day apart: the last one of
    /// an earlier day and the one that follows it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen_heads: Vec<SeenHead>,
    pub last_head_number: u64,
    pub last_head_digest: String,
    pub last_verified_at: u64,
    pub status: RecoveryStatus,
    /// The last test of the kit read a storage root by itself, and not only
    /// through the service. States of before do not say.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_independently: bool,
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

    /// Keeps the keys of an epoch until a verified history proves them.
    pub fn set_aside(&mut self, keys: EpochKeys) {
        if !self.set_aside.contains(&keys) && !self.epochs().contains(&keys) {
            self.set_aside.push(keys);
        }
    }

    /// Puts prepared keys with those that a verified history has to prove. An
    /// attempt may have used them, so no other one does.
    pub(crate) fn retire_next_keys(&mut self) {
        if let Some(next) = self.next_keys.take() {
            self.keep_owner_seed(next.owner_seed);
            self.set_aside(EpochKeys {
                access_epoch: next.access_epoch,
                scope_access: next.scope_access,
                catalog_key: next.catalog_key,
            });
        }
    }

    /// Keeps an owner signing key until a verified history names it.
    pub fn keep_owner_seed(&mut self, seed: Secret) {
        if seed != self.owner_seed && !self.other_owner_seeds.contains(&seed) {
            self.other_owner_seeds.push(seed);
        }
    }

    /// Takes over the keys that a verified history proves: the epoch of its
    /// head is the present one, whatever number another history reached.
    pub(crate) fn settle_epochs(&mut self, present: EpochKeys, earlier: Vec<EpochKeys>) {
        let mut rest = std::mem::take(&mut self.set_aside);
        rest.extend(self.epochs());
        rest.retain(|k| *k != present && !earlier.contains(k));
        let excess = rest.len().saturating_sub(SET_ASIDE);
        rest.drain(..excess);
        self.set_aside = rest;
        self.access_epoch = present.access_epoch;
        self.scope_access = present.scope_access;
        self.catalog_key = present.catalog_key;
        self.earlier_epochs = earlier;
    }

    /// Makes the owner key with this public key the present one, when this
    /// device has it.
    pub(crate) fn settle_owner(&mut self, public: [u8; 32]) {
        let is = |t: &Secret| seed(t).is_ok_and(|s| SigningKey::from_seed(&s).public() == public);
        if self.owner_seed.is_empty() || !is(&self.owner_seed) {
            if let Some(at) = self.other_owner_seeds.iter().position(is) {
                let found = self.other_owner_seeds.remove(at);
                let before = std::mem::replace(&mut self.owner_seed, found);
                if !before.is_empty() {
                    self.other_owner_seeds.push(before);
                }
            }
        }
        let excess = self.other_owner_seeds.len().saturating_sub(SET_ASIDE);
        self.other_owner_seeds.drain(..excess);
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

    /// The kit was reopened and restored the probe; `alone` when the reader
    /// had nothing but the kit and read access to a storage root.
    pub fn kit_opened(&mut self, alone: bool) {
        self.status = RecoveryStatus::RecoveryReady;
        self.read_independently = alone;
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

pub(crate) fn seed(text: &str) -> Result<[u8; 32], ArchiveError> {
    let bytes =
        Zeroizing::new(hex::decode(text).map_err(|_| ArchiveError::malformed("bad key seed"))?);
    bytes[..]
        .try_into()
        .map_err(|_| ArchiveError::malformed("bad key seed length"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_stored_as_a_plain_string_and_never_shown() {
        // The form in which every state before kept its keys.
        let s: Secret = serde_json::from_str("\"abc\"").unwrap();
        assert_eq!(&*s, "abc");
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"abc\"");
        assert_eq!(format!("{s:?}"), "Secret");
        assert!(std::ptr::eq(s.as_ptr(), s.clone().as_ptr()));
    }
}
