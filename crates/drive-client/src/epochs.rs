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

use std::collections::BTreeSet;

use age::secrecy::ExposeSecret;
use drive_archive::archive::Archive;
use drive_archive::crypto::{self, Identity, Recipient, SigningKey};
use drive_archive::history::{AuthorityState, History};
use drive_archive::model::{caps, CatalogKeyEnvelope, RecipientKind, Revision};
use drive_archive::{ArchiveError, Id};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::state::{DeviceState, EpochKeys};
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
    scope: Vec<(u64, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
}

pub(crate) fn secret_text(id: &Identity) -> String {
    id.secret().expose_secret().to_string()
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
            owner: self.owner.as_ref().map(|k| hex::encode(*k.seed())),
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
                let seed: [u8; 32] = Zeroizing::new(hex::decode(t).map_err(|_| bad())?)[..]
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

/// The first epoch number that no revision of the chain uses or names.
pub(crate) fn next_epoch(archive: &Archive, history: &History) -> Result<u64> {
    chain(archive, history)
        .flat_map(|r| {
            r.catalog_keys
                .iter()
                .map(|k: &CatalogKeyEnvelope| k.access_epoch)
                .chain([r.access_epoch])
        })
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| ArchiveError::invalid("the vault has no further access epoch"))
}

/// Whether the state lacks something that the history says this device has:
/// the keys of an epoch, or the owner key of an owner device.
fn lacks(state: &DeviceState, archive: &Archive, history: &History) -> Result<(bool, bool)> {
    let have: BTreeSet<u64> = state.epochs().iter().map(|e| e.access_epoch).collect();
    let epochs = !needed(archive, history).is_subset(&have);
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
/// have. What does not arrive stays missing: replay then stops there.
pub(crate) fn catch_up(
    store: &dyn Store,
    state: &mut DeviceState,
    archive: &Archive,
    history: &History,
) -> Result<()> {
    let (epochs, owner) = lacks(state, archive, history)?;
    if !epochs && !owner {
        return Ok(());
    }
    let unwrap = Identity::parse(&state.device_unwrap)?;
    for e in store.envelopes(state.vault())? {
        let Ok(keys) = DeviceKeys::open(&e.envelope, &unwrap, e.access_epoch) else {
            continue;
        };
        for found in proven(archive, history, &keys) {
            state.add_epoch(found);
        }
        if let (true, Some(key), Some(h)) = (owner, &keys.owner, history.head()) {
            if key.public() == h.state.owner_key {
                state.owner_seed = hex::encode(*key.seed());
            }
        }
    }
    Ok(())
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
