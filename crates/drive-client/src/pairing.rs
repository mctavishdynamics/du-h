//! Device pairing: a new device makes its own keys; an owner device checks
//! the fingerprint that the owner types, signs a grant and wraps the scope
//! access key for the new device; the new device checks the grant against
//! the trust anchor of its fingerprint before it uses anything.
//!
//! The pairing fingerprint is scrypt (N = 2^15, r = 8, p = 1) with the salt
//! `drive pairing fingerprint v2`, over the trust anchor, the request
//! identifier, the device identifier, the device signing key and the device
//! unwrap recipient text, each with a 4-byte big-endian length. The first
//! 100 bits are 20 base32 characters (RFC 4648 alphabet), shown in groups of
//! five. A service that puts its own keys in place of those of the device
//! has to find two inputs with one code, about 2^50 tries, and the scrypt
//! makes each of them cost 32 MiB of memory work.
//!
//! Version 1 was one fast hash over the same inputs. A request says its
//! version; an owner device takes no other than the present one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use drive_archive::archive::Archive;
use drive_archive::crypto::{self, Identity, Recipient, SigningKey};
use drive_archive::history::BranchSelector;
use drive_archive::model::{caps, AuthorityChange, Grant, FLAG_SYSTEM};
use drive_archive::{ArchiveError, Id};

use crate::epochs::{self, DeviceKeys};
use crate::session::keyring;
use crate::state::{DeviceState, RecoveryStatus, Secret};
use crate::store::Store;
use crate::{resolve, Clock, Result, Session, SYSTEM_FOLDER_NAME};

/// The lifetime of a pairing request.
pub const REQUEST_LIFETIME_MINUTES: u64 = 10;
/// The version of the fingerprint, which each request names. A request
/// without one is of version 1.
pub const CODE_VERSION: u32 = 2;
/// The characters of a fingerprint.
pub const FINGERPRINT_CHARACTERS: usize = 20;
/// The capabilities that a pairing gives when the approval names none. Manage
/// is given only when the approval names it, to a device that asked for it,
/// and always together with every other capability. The apps name it for a
/// device of the owner unless the person turns it off.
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
    let mut input = Vec::new();
    for part in [
        &trust_anchor[..],
        &request_id.0[..],
        &device_id.0[..],
        &signing_key[..],
        unwrap_recipient.as_bytes(),
    ] {
        input.extend_from_slice(&(part.len() as u32).to_be_bytes());
        input.extend_from_slice(part);
    }
    let mut bytes = [0u8; 32];
    let cost = scrypt::Params::new(15, 8, 1, bytes.len()).expect("a valid cost");
    scrypt::scrypt(&input, b"drive pairing fingerprint v2", &cost, &mut bytes)
        .expect("a valid length");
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

/// When this device saw a request for the first time, by its own clock. The
/// service names the end of a request, but it does not get more time by that.
pub fn first_seen(request: Id, now: u64) -> u64 {
    static SEEN: Mutex<Option<HashMap<Id, u64>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(HashMap::new);
    // A request of yesterday is forgotten at the service too.
    seen.retain(|_, at| now.saturating_sub(*at) < 86_400);
    *seen.entry(request).or_insert(now)
}

/// Refuses a request that this device saw longer ago than a request lives.
fn in_time(request: Id, now: u64) -> Result<()> {
    if now.saturating_sub(first_seen(request, now)) > REQUEST_LIFETIME_MINUTES * 60 {
        return Err(ArchiveError::invalid(
            "the request expired; start again on the new device",
        ));
    }
    Ok(())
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

    /// The keys of a device that is enrolled already and asks to become an
    /// owner device.
    pub fn of(state: &DeviceState) -> Result<Self> {
        let keys = state.keys()?;
        Ok(Self {
            device_id: state.device(),
            signing: keys.device,
            unwrap: keys.device_unwrap,
        })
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
    /// The version of the fingerprint that the new device shows.
    pub code_version: u32,
}

/// What an owner device gives the service when it approves.
#[derive(Clone, Debug)]
pub struct Approval {
    pub grant_id: Id,
    pub access_epoch: u64,
    /// The scope access keys and, for an owner device, the owner signing
    /// key, sealed for the unwrap key of the new device.
    pub envelope: Vec<u8>,
}

impl Session {
    /// Approves a pairing request when the fingerprint that the owner typed
    /// matches the one this device computes from the request and the pinned
    /// trust anchor. It signs the grant in a catalog revision and wraps the
    /// scope access keys for the new device; the new device needs those of
    /// every epoch to read the history. A device that gets manage becomes an
    /// owner device, and gets the owner signing key too.
    pub fn approve_pairing(
        &mut self,
        request: &PairingRequest,
        typed_fingerprint: &str,
        label: &str,
        capabilities: u64,
    ) -> Result<Approval> {
        let label = crate::sharing::one_line(label);
        self.approve_labelled(request, typed_fingerprint, &label, capabilities)
    }

    /// As [`Session::approve_pairing`], with a label that may name a person.
    pub(crate) fn approve_labelled(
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
        if request.code_version != CODE_VERSION {
            let which = if request.code_version < CODE_VERSION {
                "the new device uses an older version of this app; update it there"
            } else {
                "the new device uses a newer version of this app; update this app"
            };
            return Err(ArchiveError::new(
                drive_archive::ErrorKind::Unsupported,
                format!("{which}, and start the pairing again"),
            ));
        }
        in_time(request.request_id, (self.clock)())?;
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
        let owns = capabilities & caps::MANAGE != 0;
        if owns && capabilities != caps::ALL {
            return Err(ArchiveError::invalid(
                "full access holds every capability, not manage alone",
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
        let owner = self.keys.owner.as_ref().filter(|_| owns);
        Ok(Approval {
            grant_id,
            access_epoch: self.state.access_epoch,
            envelope: self.device_keys(owner).seal(&recipient),
        })
    }

    /// Revokes every current grant of `device` and starts a new access epoch
    /// in the same revision, so that the device opens nothing that is written
    /// from there on. An owner device also held the owner signing key, with
    /// which it could give itself a new grant, so its removal replaces that
    /// key too.
    pub fn revoke_device(&mut self, device: Id) -> Result<usize> {
        if device == self.state.device() {
            return Err(ArchiveError::invalid("a device does not revoke itself"));
        }
        self.revoke(|g| g.device_id == device)
    }

    /// Revokes one grant, and leaves the others of its device.
    pub fn revoke_grant(&mut self, grant: Id) -> Result<usize> {
        self.revoke(|g| g.grant_id == grant)
    }

    pub(crate) fn revoke(&mut self, which: impl Fn(&Grant) -> bool) -> Result<usize> {
        self.only_people(&which)?;
        let mut attempt = 0;
        let mut count = 0;
        loop {
            let (changes, owned) = self.revocations(&which);
            if changes.is_empty() {
                // An earlier attempt arrived after all, or another owner
                // device was first.
                if attempt > 0 {
                    return Ok(count);
                }
                return Err(ArchiveError::missing("the device holds no current grant"));
            }
            count = changes.len();
            let recovery = self.recovery.clone();
            match self.start_epoch(changes, &recovery, owned) {
                Ok(_) => return Ok(count),
                Err(e) => {
                    attempt += 1;
                    if attempt > 3 || crate::store::is_pending(&e) || self.reload().is_err() {
                        return Err(e);
                    }
                    let done = self.revocations(&which).0.is_empty();
                    if !done && !e.message.contains("staleHead") {
                        return Err(e);
                    }
                }
            }
        }
    }

    /// The revocations of these current grants, and whether one of them is of
    /// an owner device.
    fn revocations(&self, which: impl Fn(&Grant) -> bool) -> (Vec<AuthorityChange>, bool) {
        let mut changes = Vec::new();
        let mut owned = false;
        for g in self
            .history
            .head()
            .iter()
            .flat_map(|h| h.state.grants.values())
        {
            if which(&g.grant) && g.revoked_at.is_none() {
                owned |= g.grant.capabilities & caps::MANAGE != 0;
                changes.push(AuthorityChange::Revocation {
                    vault_id: self.state.vault(),
                    grant_id: g.grant.grant_id,
                });
            }
        }
        (changes, owned)
    }

    /// The devices that hold manage now. With one alone, its loss ends the
    /// administration of the vault.
    pub fn owner_devices(&self) -> Vec<Id> {
        let Some(h) = self.history.head() else {
            return Vec::new();
        };
        let mut out: Vec<Id> = epochs::current_grants(&h.state, h.number, (self.clock)())
            .into_iter()
            .filter(|g| g.3)
            .map(|g| g.1)
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// The trust anchor that this device pinned.
    pub fn trust_anchor(&self) -> Result<[u8; 32]> {
        hex::decode(&self.state.trust_anchor)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| ArchiveError::malformed("state trust anchor"))
    }
}

/// What a device says once when it joined: what it sees now could not be
/// checked against an earlier view.
pub const FIRST_SIGHT: &str = "This device sees the vault for the first time. It trusts the state it received now, and notices older states from here on.";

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
            "the pairing was not approved by a device with full access: {why}"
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
    let foreign = || refused("the grant is not for the current epoch of the vault scope");
    if Some(grant.scope_id) != head.state.vault_scope {
        return Err(foreign());
    }
    // Each scope access key must open the catalog key that a signed revision
    // wraps for it, which proves that the envelope holds the right key.
    let received = DeviceKeys::open(envelope, &keys.unwrap, grant.access_epoch)?;
    let mut proven = epochs::proven(&archive, &history, &received);
    let first = proven
        .pop()
        .ok_or_else(|| refused("the envelope does not open the catalog key"))?;
    // An owner device proves itself with the owner key that is valid now.
    let owner_seed = match &received.owner {
        Some(k) if grant.capabilities & caps::MANAGE != 0 => {
            if k.public() != head.state.owner_key {
                return Err(refused("the owner key is not the one of the vault"));
            }
            hex::encode(*k.seed()).into()
        }
        _ => Secret::default(),
    };
    let mut state = DeviceState {
        vault_id: vault.hex(),
        device_id: keys.device_id.hex(),
        device_label: label.into(),
        grant_id: grant.grant_id.hex(),
        scope_id: grant.scope_id.hex(),
        root_node: Id::ZERO.hex(),
        system_folder: Id::ZERO.hex(),
        access_epoch: first.access_epoch,
        recovery_epoch: 0,
        recovery_recipient: String::new(),
        trust_anchor: hex::encode(trust_anchor),
        owner_seed,
        device_seed: hex::encode(*keys.signing.seed()).into(),
        device_unwrap: epochs::secret_text(&keys.unwrap),
        scope_access: first.scope_access,
        catalog_key: first.catalog_key,
        earlier_epochs: Vec::new(),
        set_aside: Vec::new(),
        other_owner_seeds: Vec::new(),
        next_keys: None,
        grants: Some(resolve::known_grants(&head.state)),
        recovery_change: None,
        continuations: Vec::new(),
        seen_heads: Vec::new(),
        last_head_number: head.number,
        last_head_digest: head.digest.hex(),
        last_verified_at: clock(),
        status: RecoveryStatus::RecoveryReady,
        read_independently: false,
        probe_node: None,
    };
    for k in proven {
        state.set_aside(k);
    }
    // The keys can have changed again after the approval; the service holds
    // an envelope for this grant then. Without it the grant is not current.
    epochs::catch_up(store.as_ref(), &mut state, &archive, &history)?;
    if state.access_epoch
        != epochs::needed(&archive, &history)
            .last()
            .copied()
            .unwrap_or(0)
    {
        return Err(foreign());
    }
    let ring = keyring(&state, &state.keys()?);
    let (catalog_view, stop) = archive.catalog(&history, &ring, None);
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
    let (recovery_epoch, recovery_recipient) =
        epochs::recovery_recipients(&archive, &history, state.access_epoch)
            .first()
            .cloned()
            .ok_or_else(|| ArchiveError::invalid("no recovery recipient is pinned"))?;
    state.recovery_epoch = recovery_epoch;
    state.recovery_recipient = recovery_recipient;
    state.root_node = root.hex();
    state.system_folder = system.hex();
    state.probe_node = catalog_view
        .lookup(&Session::probe_path())
        .map(|id| id.hex());
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The vectors come from the scrypt of the Python standard library.
    #[test]
    fn fingerprint_known_answers() {
        let one = fingerprint(&[7; 32], Id([1; 16]), Id([2; 16]), &[3; 32], "age1example");
        assert_eq!(one, "YIL6L 22AKT GG2P7 GW5JS");
        let two = fingerprint(&[0; 32], Id([0; 16]), Id([255; 16]), &[9; 32], "");
        assert_eq!(two, "RH5SH ST32B WWEBV MXBBF");
    }

    #[test]
    fn a_request_gets_no_more_time_than_this_clock_gives() {
        let (r, t) = (Id::random(), 1_800_000_000);
        assert_eq!(first_seen(r, t), t);
        in_time(r, t + 600).unwrap();
        assert_eq!(first_seen(r, t + 300), t);
        assert!(in_time(r, t + 601).unwrap_err().message.contains("expired"));
    }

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
