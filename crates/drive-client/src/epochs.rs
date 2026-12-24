//! The access epochs of the vault scope. Each epoch has one scope access key
//! and one catalog key. A device that is removed keeps the keys of the epochs
//! that it knew, so its removal starts a new epoch in the same revision, and
//! only the remaining devices and the recovery recipient get the new keys.
//!
//! The archive holds, in the revision that starts an epoch, the catalog key
//! wrapped for the scope access key and for the recovery recipients. The scope
//! access key reaches each device in an envelope for its unwrap key, which
//! the service stores as opaque bytes and which is there before the revision
//! is. A device uses such a key only when it opens the catalog key of the
//! signed revision, so an envelope that somebody else made is of no use.

use std::collections::{BTreeMap, BTreeSet};

use age::secrecy::ExposeSecret;
use drive_archive::archive::Archive;
use drive_archive::crypto::{self, Identity, Recipient, SigningKey};
use drive_archive::history::{AuthorityState, History};
use drive_archive::model::{caps, RecipientKind, Revision};
use drive_archive::{ArchiveError, Id};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::state::{DeviceState, EpochKeys, NextKeys, Secret};
use crate::store::Store;
use crate::Result;

/// The largest envelope that a device opens.
const LIMIT: usize = 1 << 20;

/// An envelope of one device, as the service stores it.
#[derive(Clone, Debug)]
pub struct GrantEnvelope {
    pub grant_id: Id,
    pub access_epoch: u64,
    pub envelope: Vec<u8>,
}

/// What an owner device hands to another device: the scope access key of
/// every epoch and, for an owner device, the owner signing key.
pub struct DeviceKeys {
    pub scope: Vec<(u64, Identity)>,
    pub owner: Option<SigningKey>,
}

#[derive(Serialize, Deserialize)]
struct Content {
    v: u64,
    scope: Vec<(u64, Secret)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<Secret>,
}

pub(crate) fn secret_text(id: &Identity) -> Secret {
    id.secret().expose_secret().to_string().into()
}

impl DeviceKeys {
    /// One key alone is its text, the form of the first version, so that an
    /// older client still pairs with a vault of one epoch.
    pub fn seal(&self, to: &Recipient) -> Vec<u8> {
        if let ([(_, only)], None) = (&self.scope[..], &self.owner) {
            return crypto::seal(&only.secret_bytes(), &[to]);
        }
        let content = Content {
            v: 2,
            scope: self
                .scope
                .iter()
                .map(|(n, k)| (*n, secret_text(k)))
                .collect(),
            owner: self.owner.as_ref().map(|k| hex::encode(*k.seed()).into()),
        };
        let text = Zeroizing::new(serde_json::to_vec(&content).expect("keys serialize"));
        crypto::seal(&text, &[to])
    }

    /// Opens an envelope. `epoch` is the one of a single key.
    pub fn open(envelope: &[u8], unwrap: &Identity, epoch: u64) -> Result<Self> {
        let plain = crypto::open(envelope, &[unwrap], LIMIT)?;
        let bad = || ArchiveError::malformed("the envelope does not hold keys");
        let text = std::str::from_utf8(&plain).map_err(|_| bad())?;
        if !text.starts_with('{') {
            return Ok(Self {
                scope: vec![(epoch, Identity::parse(text)?)],
                owner: None,
            });
        }
        let c: Content = serde_json::from_str(text).map_err(|_| bad())?;
        if c.v != 2 {
            return Err(ArchiveError::unsupported(
                "the envelope is from a newer version of the app; update this device",
            ));
        }
        let owner = match c.owner {
            None => None,
            Some(t) => {
                let seed: [u8; 32] = Zeroizing::new(hex::decode(&*t).map_err(|_| bad())?)[..]
                    .try_into()
                    .map_err(|_| bad())?;
                Some(SigningKey::from_seed(&seed))
            }
        };
        Ok(Self {
            scope: c
                .scope
                .iter()
                .map(|(n, k)| Ok((*n, Identity::parse(k)?)))
                .collect::<Result<_>>()?,
            owner,
        })
    }
}

/// The revisions of the verified chain, oldest first.
fn chain<'a>(archive: &'a Archive, history: &'a History) -> impl Iterator<Item = &'a Revision> {
    history
        .chain
        .iter()
        .filter_map(|&i| archive.revisions.get(&history.nodes[i].digest))
        .map(|r| &r.revision)
}

/// The catalog key of an epoch that a scope access key opens.
fn catalog_key(
    archive: &Archive,
    history: &History,
    epoch: u64,
    scope_access: &Identity,
) -> Option<Identity> {
    chain(archive, history)
        .flat_map(|r| {
            r.catalog_keys
                .iter()
                .filter(move |k| k.scope_id == r.scope_id)
        })
        .filter(|k| {
            k.access_epoch == epoch && k.envelope.recipient_kind == RecipientKind::ScopeAccess
        })
        .find_map(|k| k.envelope.unwrap(scope_access).ok())
}

/// Checks the keys of an envelope against the history and returns those that
/// belong to it.
pub(crate) fn proven(archive: &Archive, history: &History, keys: &DeviceKeys) -> Vec<EpochKeys> {
    keys.scope
        .iter()
        .filter_map(|(epoch, scope)| {
            let catalog = catalog_key(archive, history, *epoch, scope)?;
            Some(EpochKeys {
                access_epoch: *epoch,
                scope_access: secret_text(scope),
                catalog_key: secret_text(&catalog),
            })
        })
        .collect()
}

/// The epochs whose keys a device needs for the catalog of the chain.
pub(crate) fn needed(archive: &Archive, history: &History) -> BTreeSet<u64> {
    chain(archive, history).map(|r| r.access_epoch).collect()
}

/// The number of the epoch that follows the one of the head.
pub(crate) fn next_epoch(archive: &Archive, history: &History) -> Result<u64> {
    chain(archive, history)
        .last()
        .map_or(0, |r| r.access_epoch)
        .checked_add(1)
        .ok_or_else(|| ArchiveError::invalid("the vault has no further access epoch"))
}

/// Keys for the epoch that follows the one of the head.
pub(crate) fn new_keys(archive: &Archive, history: &History) -> Result<NextKeys> {
    Ok(NextKeys {
        access_epoch: next_epoch(archive, history)?,
        scope_access: secret_text(&Identity::generate()),
        catalog_key: secret_text(&Identity::generate()),
        owner_seed: hex::encode(*SigningKey::generate().seed()).into(),
    })
}

/// Chooses the keys of this device for a history: those that its signed
/// revisions prove, with the epoch of its head as the present one, and the
/// owner key that it names. Two histories can use one epoch number for
/// different keys. Without the keys of the head nothing changes.
pub(crate) fn settle(state: &mut DeviceState, archive: &Archive, history: &History) {
    let Some(head) = chain(archive, history).last().map(|r| r.access_epoch) else {
        return;
    };
    let mut found: BTreeMap<u64, EpochKeys> = BTreeMap::new();
    let mut candidates = state.epochs();
    candidates.extend(state.set_aside.iter().cloned());
    for k in candidates {
        if found.contains_key(&k.access_epoch) {
            continue;
        }
        let Ok(scope) = Identity::parse(&k.scope_access) else {
            continue;
        };
        if let Some(catalog) = catalog_key(archive, history, k.access_epoch, &scope) {
            let text = secret_text(&catalog);
            // The same key stays where it is in memory.
            let catalog_key = if text == k.catalog_key {
                k.catalog_key.clone()
            } else {
                text
            };
            found.insert(k.access_epoch, EpochKeys { catalog_key, ..k });
        }
    }
    if let Some(present) = found.remove(&head) {
        state.settle_epochs(present, found.into_values().collect());
    }
    if let Some(h) = history.head() {
        state.settle_owner(h.state.owner_key);
    }
}

/// The epochs whose keys the state holds. A key counts only when the history
/// proves it: another branch may have used the number.
pub(crate) fn held(state: &DeviceState, archive: &Archive, history: &History) -> BTreeSet<u64> {
    let proves = |e: &EpochKeys| {
        Identity::parse(&e.scope_access)
            .is_ok_and(|k| catalog_key(archive, history, e.access_epoch, &k).is_some())
    };
    let all = state.epochs().into_iter().filter(proves);
    all.map(|e| e.access_epoch).collect()
}

/// Whether the state lacks something that the history says this device has:
/// the keys of an epoch, or the owner key of an owner device.
fn lacks(state: &DeviceState, archive: &Archive, history: &History) -> Result<(bool, bool)> {
    let epochs = !needed(archive, history).is_subset(&held(state, archive, history));
    let keys = state.keys()?;
    let owner = history.head().is_some_and(|h| {
        let held = h
            .state
            .capabilities(state.device(), &keys.device.public(), h.number, 0);
        held & caps::MANAGE != 0
            && keys.owner.as_ref().map(SigningKey::public) != Some(h.state.owner_key)
    });
    Ok((epochs, owner))
}

/// Fetches and checks the keys that the history says this device should
/// have. What does not arrive stays missing: replay then stops there. The
/// answer is whether the device has everything now.
pub(crate) fn catch_up(
    store: &dyn Store,
    state: &mut DeviceState,
    archive: &Archive,
    history: &History,
) -> Result<bool> {
    settle(state, archive, history);
    let (epochs, owner) = lacks(state, archive, history)?;
    if !epochs && !owner {
        return Ok(true);
    }
    let unwrap = Identity::parse(&state.device_unwrap)?;
    for e in store.envelopes(state.vault())? {
        let Ok(keys) = DeviceKeys::open(&e.envelope, &unwrap, e.access_epoch) else {
            continue;
        };
        for found in proven(archive, history, &keys) {
            state.set_aside(found);
        }
        if let (true, Some(key), Some(h)) = (owner, &keys.owner, history.head()) {
            if key.public() == h.state.owner_key {
                state.keep_owner_seed(hex::encode(*key.seed()).into());
            }
        }
    }
    settle(state, archive, history);
    Ok(lacks(state, archive, history)? == (false, false))
}

/// The recovery recipients that new keys are wrapped for. They are the ones
/// that the present access epoch was started for, and every one that was
/// pinned since. So an epoch that starts without an old recipient retires it,
/// for every device that reads the history.
pub(crate) fn recovery_recipients(
    archive: &Archive,
    history: &History,
    access_epoch: u64,
) -> Vec<(u64, String)> {
    let Some(head) = history.head() else {
        return Vec::new();
    };
    let pins = &head.state.recovery_pins;
    let started = history.chain.iter().find_map(|&i| {
        let n = &history.nodes[i];
        let r = &archive.revisions.get(&n.digest)?.revision;
        (r.access_epoch == access_epoch).then_some((n, r))
    });
    let named: BTreeSet<u64> = started
        .filter(|(n, _)| n.signer_caps & caps::MANAGE != 0)
        .into_iter()
        .flat_map(|(_, r)| &r.catalog_keys)
        .filter(|k| {
            k.access_epoch == access_epoch && k.envelope.recipient_kind == RecipientKind::Recovery
        })
        .map(|k| k.envelope.recipient_epoch)
        .filter(|n| pins.contains_key(n))
        .collect();
    let last = named.last().copied();
    pins.iter()
        .filter(|(n, _)| named.contains(n) || last.is_none_or(|l| **n > l))
        .map(|(n, r)| (*n, r.clone()))
        .collect()
}

/// The devices that hold a current grant, with their unwrap recipient and
/// whether they are owner devices, one entry for each grant.
pub(crate) fn current_grants(
    state: &AuthorityState,
    number: u64,
    now: u64,
) -> Vec<(Id, Id, String, bool)> {
    state
        .grants
        .values()
        .filter(|g| {
            let x = &g.grant;
            g.revoked_at.is_none()
                && (x.expiry_revision == 0 || number <= x.expiry_revision)
                && (x.expiry_time == 0 || now <= x.expiry_time)
        })
        .map(|g| {
            (
                g.grant.grant_id,
                g.grant.device_id,
                g.grant.device_unwrap_recipient.clone(),
                g.grant.capabilities & caps::MANAGE != 0,
            )
        })
        .collect()
}
