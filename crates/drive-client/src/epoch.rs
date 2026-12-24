//! Access epochs: the vault keys that a revocation replaces, how the new
//! keys reach the remaining devices, and how a device takes them.
//!
//! An envelope is age ciphertext for the unwrap key of one device. Its
//! first line is the scope access key of the envelope's epoch. Each further
//! line is an earlier epoch and its key, separated by a space. The service
//! stores envelopes and can open none. A device believes no envelope by
//! itself: a key counts only when it opens the catalog key that a signed
//! revision of its epoch carries.

use drive_archive::archive::Archive;
use drive_archive::catalog::KeyRing;
use drive_archive::crypto::{self, Identity, Recipient};
use drive_archive::history::History;
use drive_archive::model::{CatalogKeyEnvelope, Envelope, RecipientKind};
use drive_archive::{ArchiveError, Id};
use zeroize::Zeroizing;

use crate::state::{key_text, DeviceState, EpochKeys, Keys};
use crate::store::{DeviceEnvelope, Store};
use crate::Result;

/// The largest opened envelope.
const LIMIT: usize = 64 * 1024;

/// New vault keys for the epoch after `current`.
pub(crate) fn next(current: u64) -> EpochKeys {
    EpochKeys {
        access_epoch: current + 1,
        scope_access: Identity::generate(),
        catalog: Identity::generate(),
    }
}

/// The envelopes of a new catalog key in the revision that introduces it.
pub(crate) fn catalog_envelopes(
    keys: &EpochKeys,
    scope: Id,
    recovery_epoch: u64,
    recovery: &Recipient,
) -> Vec<CatalogKeyEnvelope> {
    [
        (RecipientKind::Recovery, recovery_epoch, recovery.clone()),
        (
            RecipientKind::ScopeAccess,
            keys.access_epoch,
            keys.scope_access.recipient(),
        ),
    ]
    .into_iter()
    .map(|(kind, epoch, recipient)| CatalogKeyEnvelope {
        scope_id: scope,
        access_epoch: keys.access_epoch,
        envelope: Envelope::wrap(&keys.catalog, kind, epoch, &recipient),
    })
    .collect()
}

/// Seals the scope access key `newest` and the keys of the earlier epochs
/// for one device.
pub(crate) fn seal(newest: &Identity, earlier: &[(u64, &Identity)], device: &Recipient) -> Vec<u8> {
    let mut text = Zeroizing::new(key_text(newest));
    for (epoch, key) in earlier {
        let key = Zeroizing::new(key_text(key));
        text.push_str(&format!("\n{epoch} "));
        text.push_str(&key);
    }
    crypto::seal(text.as_bytes(), &[device])
}

/// Opens an envelope of `epoch`: the scope access keys by epoch, ascending.
fn unseal(envelope: &[u8], device: &Identity, epoch: u64) -> Result<Vec<(u64, Identity)>> {
    let bad = || ArchiveError::malformed("the key envelope does not parse");
    let plain = crypto::open(envelope, &[device], LIMIT)?;
    let text = std::str::from_utf8(&plain).map_err(|_| bad())?;
    let mut lines = text.lines();
    let newest = Identity::parse(lines.next().ok_or_else(bad)?)?;
    let mut keys = vec![(epoch, newest)];
    for line in lines {
        let (n, key) = line.split_once(' ').ok_or_else(bad)?;
        let n: u64 = n.parse().map_err(|_| bad())?;
        if n >= epoch {
            return Err(bad());
        }
        keys.push((n, Identity::parse(key)?));
    }
    keys.sort_by_key(|(n, _)| *n);
    Ok(keys)
}

/// The catalog key of an epoch, from the signed revisions of the chain.
fn catalog_key(
    archive: &Archive,
    history: &History,
    scope: Id,
    epoch: u64,
    scope_access: &Identity,
) -> Option<Identity> {
    history
        .chain
        .iter()
        .map(|&i| &archive.revisions[&history.nodes[i].digest].revision)
        .flat_map(|r| r.catalog_keys.iter())
        .filter(|k| {
            k.scope_id == scope
                && k.access_epoch == epoch
                && k.envelope.recipient_kind == RecipientKind::ScopeAccess
        })
        .find_map(|k| k.envelope.unwrap(scope_access).ok())
}

/// Opens an envelope and proves each key against the signed history. The
/// result holds every epoch of the history after `after` up to `epoch`,
/// ascending; an envelope that lacks one is refused.
pub(crate) fn open(
    envelope: &[u8],
    device: &Identity,
    epoch: u64,
    after: u64,
    scope: Id,
    archive: &Archive,
    history: &History,
) -> Result<Vec<EpochKeys>> {
    let mut out: Vec<EpochKeys> = Vec::new();
    for (n, scope_access) in unseal(envelope, device, epoch)? {
        if n <= after {
            continue;
        }
        let catalog = catalog_key(archive, history, scope, n, &scope_access).ok_or_else(|| {
            ArchiveError::auth("the envelope does not open the catalog key of its epoch")
        })?;
        out.push(EpochKeys {
            access_epoch: n,
            scope_access,
            catalog,
        });
    }
    let whole = out.iter().map(|k| k.access_epoch).eq(after + 1..=epoch);
    if !whole {
        return Err(ArchiveError::auth(
            "the envelope does not hold the key of every access epoch",
        ));
    }
    Ok(out)
}

/// Takes the keys of the epochs that the verified head is ahead of this
/// device. Without them the device stops: it never goes on in an epoch
/// that a revocation ended.
pub(crate) fn follow(
    store: &dyn Store,
    state: &mut DeviceState,
    device: &Identity,
    archive: &Archive,
    history: &History,
) -> Result<bool> {
    let Some(head) = history.head() else {
        return Ok(false);
    };
    let epoch = archive.revisions[&head.digest].revision.access_epoch;
    if epoch <= state.access_epoch {
        return Ok(false);
    }
    let mine = |e: &DeviceEnvelope| {
        e.access_epoch == epoch
            && head
                .state
                .grants
                .get(&e.grant_id)
                .is_some_and(|g| g.grant.device_id == state.device() && g.revoked_at.is_none())
    };
    let keys = store
        .envelopes(state.vault())?
        .iter()
        .filter(|e| mine(e))
        .find_map(|e| {
            open(
                &e.envelope,
                device,
                epoch,
                state.access_epoch,
                state.scope(),
                archive,
                history,
            )
            .ok()
        })
        .ok_or_else(|| {
            ArchiveError::access(
                "the vault has a new key since a device was removed, and this device has not received it; open the drive on an owner device",
            )
        })?;
    for k in &keys {
        state.rotate_to(k);
    }
    Ok(true)
}

/// The key ring of a device: its scope access key of every epoch.
pub(crate) fn keyring(scope: Id, epoch: u64, keys: &Keys) -> KeyRing {
    KeyRing {
        recovery: Vec::new(),
        scope_access: keys
            .earlier
            .iter()
            .map(|k| (scope, k.access_epoch, k.scope_access.clone_identity()))
            .chain([(scope, epoch, keys.scope_access.clone_identity())])
            .collect(),
    }
}
