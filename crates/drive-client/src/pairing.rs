//! Device pairing: a new device makes its own keys; an owner device checks
//! the fingerprint that the owner types, signs a grant and wraps the scope
//! access key for the new device; the new device checks the grant against
//! the trust anchor of its fingerprint before it uses anything.
//!
//! The pairing fingerprint is BLAKE3 in key derivation mode, with the
//! context `drive pairing fingerprint v1`, over the trust anchor, the
//! request identifier, the device identifier, the device signing key and
//! the device unwrap recipient text, each with a 4-byte big-endian length.
//! The first 100 bits are 20 base32 characters (RFC 4648 alphabet), shown
//! in groups of five.

use std::sync::Arc;

use drive_archive::archive::Archive;
use drive_archive::catalog::KeyRing;
use drive_archive::crypto::{self, Identity, Recipient, SigningKey};
use drive_archive::history::BranchSelector;
use drive_archive::model::{caps, AuthorityChange, Grant, FLAG_SYSTEM};
use drive_archive::{ArchiveError, Id};

use crate::epoch;
use crate::state::{key_text, DeviceState, EarlierKeys, RecoveryStatus};
use crate::store::Store;
use crate::{Clock, Result, Session, SYSTEM_FOLDER_NAME};

/// The lifetime of a pairing request.
pub const REQUEST_LIFETIME_MINUTES: u64 = 10;
/// The characters of a fingerprint.
pub const FINGERPRINT_CHARACTERS: usize = 20;
/// The capabilities that pairing can give in v1. Manage stays with owner
/// devices.
pub const PAIRABLE: u64 = caps::READ | caps::CONTRIBUTE | caps::DERIVE | caps::VERIFY;

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// The pairing fingerprint, as 20 base32 characters in groups of five.
pub fn fingerprint(
    trust_anchor: &[u8; 32],
    request_id: Id,
    device_id: Id,
    signing_key: &[u8; 32],
    unwrap_recipient: &str,
) -> String {
    let mut h = blake3::Hasher::new_derive_key("drive pairing fingerprint v1");
    for part in [
        &trust_anchor[..],
        &request_id.0[..],
        &device_id.0[..],
        &signing_key[..],
        unwrap_recipient.as_bytes(),
    ] {
        h.update(&(part.len() as u32).to_be_bytes());
        h.update(part);
    }
    let digest = h.finalize();
    let bytes = digest.as_bytes();
    let mut out = String::with_capacity(FINGERPRINT_CHARACTERS + 3);
    for i in 0..FINGERPRINT_CHARACTERS {
        if i > 0 && i % 5 == 0 {
            out.push(' ');
        }
        // Five bits at bit offset 5i.
        let bit = i * 5;
        let word = u16::from_be_bytes([bytes[bit / 8], bytes[bit / 8 + 1]]);
        let index = (word >> (11 - bit % 8)) & 0x1f;
        out.push(BASE32[index as usize] as char);
    }
    out
}

/// Normalizes a typed fingerprint: case, spaces and dashes do not count.
pub fn normalize_fingerprint(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(char::to_uppercase)
        .collect()
}

/// Compares a typed fingerprint with the computed one, in constant time
/// over the characters.
pub fn fingerprints_match(typed: &str, computed: &str) -> bool {
    let a = normalize_fingerprint(typed);
    let b = normalize_fingerprint(computed);
    a.len() == b.len()
        && a.len() == FINGERPRINT_CHARACTERS
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// The keys that a new device makes for itself before it asks to pair.
pub struct PairingKeys {
    pub device_id: Id,
    pub signing: SigningKey,
    pub unwrap: Identity,
}

impl PairingKeys {
    pub fn generate() -> Self {
        Self {
            device_id: Id::random(),
            signing: SigningKey::generate(),
            unwrap: Identity::generate(),
        }
    }

    pub fn unwrap_recipient(&self) -> String {
        self.unwrap.recipient().text()
    }
}

/// A pairing request as the service relays it to an owner device.
#[derive(Clone, Debug)]
pub struct PairingRequest {
    pub request_id: Id,
    pub vault_id: Id,
    pub device_id: Id,
    pub signing_key: [u8; 32],
    pub unwrap_recipient: String,
    /// The capabilities that the new device asked for.
    pub capabilities: u64,
}

/// What an owner device gives the service when it approves.
#[derive(Clone, Debug)]
pub struct Approval {
    pub grant_id: Id,
    pub access_epoch: u64,
    /// The scope access key and those of earlier epochs, sealed for the
    /// unwrap key of the new device.
    pub envelope: Vec<u8>,
}

impl Session {
    /// Approves a pairing request when the fingerprint that the owner typed
    /// matches the one this device computes from the request and the pinned
    /// trust anchor. It signs the grant in a catalog revision and wraps only
    /// the scope access key for the new device.
    pub fn approve_pairing(
        &mut self,
        request: &PairingRequest,
        typed_fingerprint: &str,
        label: &str,
        capabilities: u64,
    ) -> Result<Approval> {
        if request.vault_id != self.state.vault() {
            return Err(ArchiveError::invalid(
                "the pairing request is for another vault",
            ));
        }
        let anchor = self.trust_anchor()?;
        let computed = fingerprint(
            &anchor,
            request.request_id,
            request.device_id,
            &request.signing_key,
            &request.unwrap_recipient,
        );
        if !fingerprints_match(typed_fingerprint, &computed) {
            return Err(ArchiveError::auth(
                "pairing failed: the codes did not match; the device was not approved",
            ));
        }
        if capabilities & !PAIRABLE != 0 {
            return Err(ArchiveError::invalid(
                "pairing gives read, contribute, derive and verify; manage stays with owner devices",
            ));
        }
        if capabilities & !request.capabilities != 0 {
            return Err(ArchiveError::invalid(
                "the approval gives capabilities that the device did not ask for",
            ));
        }
        if capabilities == 0 {
            return Err(ArchiveError::invalid("the approval gives no capability"));
        }
        let recipient = Recipient::parse(&request.unwrap_recipient)?;
        let grant_id = Id::random();
        let grant = Grant {
            vault_id: self.state.vault(),
            grant_id,
            device_id: request.device_id,
            device_signing_key: request.signing_key,
            device_unwrap_recipient: request.unwrap_recipient.clone(),
            scope_id: self.state.scope(),
            capabilities,
            access_epoch: self.state.access_epoch,
            expiry_revision: 0,
            expiry_time: 0,
            label: crypto::seal(label.as_bytes(), &[&self.keys.catalog.recipient()]),
        };
        self.commit_authority(vec![AuthorityChange::Grant(grant)])?;
        Ok(Approval {
            grant_id,
            access_epoch: self.state.access_epoch,
            envelope: epoch::seal(
                &self.keys.scope_access,
                &self
                    .keys
                    .earlier
                    .iter()
                    .map(|k| (k.access_epoch, &k.scope_access))
                    .collect::<Vec<_>>(),
                &recipient,
            ),
        })
    }

    /// Revokes every current grant of `device` in one revision, which is
    /// also the first of a new access epoch: the removed device holds no key
    /// of anything written from here on. What it could read before stays
    /// readable to it.
    pub fn revoke_device(&mut self, device: Id) -> Result<usize> {
        let state = self
            .history
            .head()
            .map(|h| h.state.clone())
            .ok_or_else(|| ArchiveError::invalid("no verified head"))?;
        if device == self.state.device() {
            return Err(ArchiveError::invalid("a device does not revoke itself"));
        }
        let (removed, remaining): (Vec<_>, Vec<_>) = state
            .grants
            .values()
            .filter(|g| g.revoked_at.is_none())
            .partition(|g| g.grant.device_id == device);
        if removed.is_empty() {
            return Err(ArchiveError::missing("the device holds no current grant"));
        }
        let changes = removed
            .iter()
            .map(|g| AuthorityChange::Revocation {
                vault_id: self.state.vault(),
                grant_id: g.grant.grant_id,
            })
            .collect();
        let remaining = remaining
            .iter()
            .map(|g| {
                let recipient = Recipient::parse(&g.grant.device_unwrap_recipient)?;
                Ok((g.grant.grant_id, recipient))
            })
            .collect::<Result<Vec<_>>>()?;
        self.commit_rotation(changes, &remaining)?;
        Ok(removed.len())
    }

    fn trust_anchor(&self) -> Result<[u8; 32]> {
        hex::decode(&self.state.trust_anchor)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| ArchiveError::malformed("state trust anchor"))
    }
}

/// Completes the pairing on the new device. It verifies the history from
/// the trust anchor that entered its fingerprint, accepts only a current
/// grant with its own keys, unwraps the scope access key and returns its
/// device state. The anchor is pinned from here on.
#[allow(clippy::too_many_arguments)]
pub fn complete_pairing(
    store: Arc<dyn Store>,
    keys: &PairingKeys,
    trust_anchor: [u8; 32],
    vault: Id,
    grant_id: Id,
    envelope: &[u8],
    label: &str,
    clock: Clock,
) -> Result<DeviceState> {
    let refused = |why: &str| {
        ArchiveError::auth(format!(
            "the pairing was not approved by an owner device: {why}"
        ))
    };
    let archive = Archive::load(vec![store.source()?], vault, &trust_anchor)
        .map_err(|f| refused(&f.error.message))?;
    let history = archive.history(&BranchSelector::None);
    if history.unresolved_fork {
        return Err(refused("the history forks"));
    }
    let head = history
        .head()
        .ok_or_else(|| refused("no revision verifies"))?;
    let head_rev = &archive.revisions[&head.digest].revision;
    let g = head
        .state
        .grants
        .get(&grant_id)
        .ok_or_else(|| refused("the history holds no such grant"))?;
    let grant = &g.grant;
    if grant.device_id != keys.device_id
        || grant.device_signing_key != keys.signing.public()
        || grant.device_unwrap_recipient != keys.unwrap_recipient()
    {
        return Err(refused("the grant names other device keys"));
    }
    if g.revoked_at.is_some() {
        return Err(refused("the grant is revoked"));
    }
    let epoch = head_rev.access_epoch;
    if Some(grant.scope_id) != head.state.vault_scope || grant.access_epoch > epoch {
        return Err(refused("the grant is not for the vault scope"));
    }
    // Each key proves itself: it opens the catalog key that a signed
    // revision of its epoch carries.
    let open = |envelope: &[u8]| {
        epoch::open(
            envelope,
            &keys.unwrap,
            epoch,
            0,
            grant.scope_id,
            &archive,
            &history,
        )
    };
    let mut keys_by_epoch = if grant.access_epoch == epoch {
        open(envelope).map_err(|e| refused(&e.message))?
    } else {
        // A device was removed after the approval. The rotation left the
        // grant as it is and gave it an envelope for the new epoch.
        store
            .envelopes(vault)?
            .iter()
            .filter(|e| e.grant_id == grant_id && e.access_epoch == epoch)
            .find_map(|e| open(&e.envelope).ok())
            .ok_or_else(|| {
                ArchiveError::access(
                    "the vault has a new key since the approval, and this device has not received it; open the drive on an owner device",
                )
            })?
    };
    let newest = keys_by_epoch.pop().expect("the epoch of the head");
    let mut keyring = KeyRing::default();
    for k in keys_by_epoch.iter().chain([&newest]) {
        keyring.scope_access.push((
            grant.scope_id,
            k.access_epoch,
            k.scope_access.clone_identity(),
        ));
    }
    let (catalog_view, stop) = archive.catalog(&history, &keyring, None);
    if let Some(stop) = stop {
        return Err(stop.error);
    }
    let root = catalog_view
        .root
        .ok_or_else(|| ArchiveError::invalid("the catalog has no root"))?;
    let system = catalog_view
        .children(root)
        .into_iter()
        .find(|n| n.flags & FLAG_SYSTEM != 0 && n.name == SYSTEM_FOLDER_NAME.as_bytes())
        .map(|n| n.id)
        .ok_or_else(|| ArchiveError::invalid("the catalog has no system area"))?;
    let recovery_recipient = head
        .state
        .recovery_pins
        .get(&head_rev.recovery_epoch)
        .cloned()
        .ok_or_else(|| ArchiveError::invalid("no recovery recipient is pinned"))?;
    Ok(DeviceState {
        vault_id: vault.hex(),
        device_id: keys.device_id.hex(),
        device_label: label.into(),
        grant_id: grant.grant_id.hex(),
        scope_id: grant.scope_id.hex(),
        root_node: root.hex(),
        system_folder: system.hex(),
        access_epoch: epoch,
        recovery_epoch: head_rev.recovery_epoch,
        recovery_recipient,
        trust_anchor: hex::encode(trust_anchor),
        owner_seed: String::new(),
        device_seed: hex::encode(*keys.signing.seed()),
        device_unwrap: key_text(&keys.unwrap),
        scope_access: key_text(&newest.scope_access),
        catalog_key: key_text(&newest.catalog),
        last_head_number: head.number,
        last_head_digest: head.digest.hex(),
        last_verified_at: clock(),
        status: RecoveryStatus::RecoveryReady,
        probe_node: catalog_view
            .lookup(&Session::probe_path())
            .map(|id| id.hex()),
        earlier_keys: keys_by_epoch
            .iter()
            .map(|k| EarlierKeys {
                access_epoch: k.access_epoch,
                scope_access: key_text(&k.scope_access),
                catalog_key: key_text(&k.catalog),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_shape_and_sensitivity() {
        let anchor = [7u8; 32];
        let (req, dev) = (Id([1; 16]), Id([2; 16]));
        let f = fingerprint(&anchor, req, dev, &[3; 32], "age1example");
        assert_eq!(f.len(), 23);
        assert_eq!(f.split(' ').count(), 4);
        assert!(normalize_fingerprint(&f)
            .bytes()
            .all(|b| BASE32.contains(&b)));
        assert!(fingerprints_match(&f.to_lowercase().replace(' ', "-"), &f));
        // Every input changes the code.
        assert_ne!(f, fingerprint(&[8; 32], req, dev, &[3; 32], "age1example"));
        assert_ne!(
            f,
            fingerprint(&anchor, Id([9; 16]), dev, &[3; 32], "age1example")
        );
        assert_ne!(
            f,
            fingerprint(&anchor, req, Id([9; 16]), &[3; 32], "age1example")
        );
        assert_ne!(f, fingerprint(&anchor, req, dev, &[4; 32], "age1example"));
        assert_ne!(f, fingerprint(&anchor, req, dev, &[3; 32], "age1other"));
        assert!(!fingerprints_match(&f[..22], &f));
        assert!(!fingerprints_match("", ""));
    }
}
