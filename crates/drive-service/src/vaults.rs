//! The authority of each vault as the service knows it: the bootstrap and
//! every accepted revision, verified with the same rules as every reader.
//! The service checks signatures and grants with public keys only.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, Method};
use drive_archive::history::{check_child, AuthorityState};
use drive_archive::model::{caps, AuthorityChange, Bootstrap, OpenedRevision, Revision};
use drive_archive::{Digest, Id};
use sqlx::{PgPool, Row};

use crate::auth::{Account, DeviceClaim};
use crate::problem::{Problem, Result};
use crate::AppState;

/// One vault: its bootstrap and the authority after its latest accepted
/// revision.
#[derive(Clone)]
pub struct VaultIndex {
    pub vault: Id,
    pub account: String,
    pub bootstrap: Bootstrap,
    pub bootstrap_digest: Digest,
    pub accepted_number: u64,
    pub accepted_digest: Digest,
    /// The access epoch of the latest accepted revision.
    pub access_epoch: u64,
    pub authority: AuthorityState,
}

impl VaultIndex {
    pub fn new(account: String, bootstrap: Bootstrap, bootstrap_digest: Digest) -> Self {
        Self {
            vault: bootstrap.vault_id,
            account,
            authority: AuthorityState::initial(&bootstrap),
            bootstrap,
            bootstrap_digest,
            accepted_number: 0,
            accepted_digest: bootstrap_digest,
            access_epoch: 0,
        }
    }

    /// Checks a revision on the latest accepted revision and returns the
    /// index after it and the capabilities of its signer.
    pub fn after(&self, opened: &OpenedRevision) -> std::result::Result<(Self, u64), String> {
        if opened.revision.predecessor != self.accepted_digest {
            return Err("the revision does not chain from the latest accepted revision".into());
        }
        let (state, caps) = check_child(
            &self.bootstrap,
            &self.authority,
            self.accepted_number,
            opened,
        )
        .map_err(|e| e.message)?;
        let mut next = self.clone();
        next.authority = state;
        next.accepted_number = opened.revision.number;
        next.accepted_digest = opened.digest;
        next.access_epoch = opened.revision.access_epoch;
        Ok((next, caps))
    }

    /// The signing keys of `device` that hold all of `need` for the next
    /// revision at `now`.
    pub fn device_keys(&self, device: Id, need: u64, now: u64) -> Vec<[u8; 32]> {
        let mut keys: Vec<[u8; 32]> = self
            .authority
            .grants
            .values()
            .filter(|g| g.grant.device_id == device)
            .map(|g| g.grant.device_signing_key)
            .collect();
        keys.dedup();
        keys.retain(|k| {
            self.authority
                .capabilities(device, k, self.accepted_number + 1, now)
                & need
                == need
        });
        keys
    }

    /// The revision that removed `device`, and the keys that it signed with
    /// while it could read. None when it still holds any grant.
    pub fn removed(&self, device: Id) -> Option<(u64, Vec<[u8; 32]>)> {
        let mut at = 0;
        let mut keys = Vec::new();
        for g in self.authority.grants.values() {
            if g.grant.device_id != device {
                continue;
            }
            at = at.max(g.revoked_at?);
            if g.grant.capabilities & caps::READ != 0
                && Some(g.grant.scope_id) == self.authority.vault_scope
                && !keys.contains(&g.grant.device_signing_key)
            {
                keys.push(g.grant.device_signing_key);
            }
        }
        (!keys.is_empty()).then_some((at, keys))
    }

    /// The devices that lost the right to contribute through a revocation
    /// in `opened`, which this index already includes.
    pub fn revoked_by(&self, opened: &OpenedRevision) -> Vec<Id> {
        let mut out = Vec::new();
        for entry in &opened.revision.authority {
            let AuthorityChange::Revocation { grant_id, .. } = &entry.change else {
                continue;
            };
            let Some(g) = self.authority.grants.get(grant_id) else {
                continue;
            };
            let device = g.grant.device_id;
            if !out.contains(&device)
                && self
                    .device_keys(device, caps::CONTRIBUTE, crate::now())
                    .is_empty()
            {
                out.push(device);
            }
        }
        out
    }

    /// Loads a vault from the database and verifies its accepted history.
    pub async fn load(db: &PgPool, vault: Id) -> Result<Option<Self>> {
        let Some(row) = sqlx::query("SELECT account, bootstrap FROM vaults WHERE vault_id = $1")
            .bind(vault.0.as_slice())
            .fetch_optional(db)
            .await?
        else {
            return Ok(None);
        };
        let bytes: Vec<u8> = row.get("bootstrap");
        let (bootstrap, digest) = Bootstrap::open(&bytes).map_err(|e| {
            Problem::internal(format!("stored bootstrap of {vault}: {}", e.message))
        })?;
        let mut index = VaultIndex::new(row.get("account"), bootstrap, digest);
        let rows = sqlx::query("SELECT bytes FROM revisions WHERE vault_id = $1 ORDER BY number")
            .bind(vault.0.as_slice())
            .fetch_all(db)
            .await?;
        for row in rows {
            let bytes: Vec<u8> = row.get("bytes");
            let opened = Revision::open(&bytes).map_err(|e| {
                Problem::internal(format!("stored revision of {vault}: {}", e.message))
            })?;
            let (next, _) = index.after(&opened).map_err(|e| {
                Problem::internal(format!(
                    "stored revision {} of {vault} does not verify: {e}",
                    opened.revision.number
                ))
            })?;
            index = next;
        }
        Ok(Some(index))
    }
}

/// The vault indexes in memory. Each vault has one lock, which serializes
/// its reservations and commits.
#[derive(Default)]
pub struct Vaults {
    map: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<Option<VaultIndex>>>>>,
}

impl Vaults {
    pub fn slot(&self, vault: Id) -> Arc<tokio::sync::Mutex<Option<VaultIndex>>> {
        self.map
            .lock()
            .expect("vault map")
            .entry(vault)
            .or_default()
            .clone()
    }
}

/// An account and a device that a request authenticated, for one vault.
pub struct Authorized {
    pub account: Account,
    pub device: Id,
}

/// Loads the index of a vault into its slot.
pub async fn index_of(
    state: &AppState,
    slot: &mut Option<VaultIndex>,
    vault: Id,
) -> Result<VaultIndex> {
    if slot.is_none() {
        *slot = VaultIndex::load(&state.db, vault).await?;
    }
    slot.clone().ok_or_else(Problem::not_found)
}

/// Takes the lock of a vault in the database until `tx` ends. A commit, a
/// new signed record and each deletion of a plan take it, so that none of
/// them passes another, also when two processes run.
pub async fn lock(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    vault: Id,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query("SELECT 1 FROM vaults WHERE vault_id = $1 FOR NO KEY UPDATE")
        .bind(vault.0.as_slice())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) fn no_grant() -> Problem {
    Problem::new(
        axum::http::StatusCode::FORBIDDEN,
        "grantDenied",
        "this device holds no current grant for the operation",
    )
}

/// Authenticates the account and the device of a request for a vault.
/// The device must hold every capability of `need`. A vault of another
/// account is not found.
#[allow(clippy::too_many_arguments)]
pub async fn authorize(
    state: &AppState,
    index: &VaultIndex,
    headers: &HeaderMap,
    method: &Method,
    path_and_query: &str,
    body: &[u8],
    need: u64,
) -> Result<Authorized> {
    let account = state.oidc.account(headers).await?;
    if account.key != index.account {
        return Err(Problem::not_found());
    }
    let claim = DeviceClaim::from_headers(headers)?;
    let keys = index.device_keys(claim.device, need, crate::now());
    if keys.is_empty() {
        return Err(no_grant());
    }
    signed(state, &claim, &keys, method, path_and_query, body).await?;
    sqlx::query(
        "INSERT INTO devices_seen (vault_id, device_id, last_seen) VALUES ($1, $2, now()) \
         ON CONFLICT (vault_id, device_id) DO UPDATE SET last_seen = now()",
    )
    .bind(index.vault.0.as_slice())
    .bind(claim.device.0.as_slice())
    .execute(&state.db)
    .await?;
    Ok(Authorized {
        account,
        device: claim.device,
    })
}

/// Checks the signature of a request with any of `keys`.
async fn signed(
    state: &AppState,
    claim: &DeviceClaim,
    keys: &[[u8; 32]],
    method: &Method,
    path_and_query: &str,
    body: &[u8],
) -> Result<()> {
    let mut last = Problem::unauthorized("the device signature does not verify");
    for key in keys {
        match claim
            .verify(
                &state.db,
                key,
                method,
                path_and_query,
                body,
                crate::now(),
                state.limits.signature_skew_seconds,
            )
            .await
        {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Authorizes a read of the signed history. A device that a revision
/// removed may still read up to that revision, so that it learns of its
/// removal from the history and not from the word of the service: the
/// answer is then the number of that revision.
pub async fn authorize_history(
    state: &AppState,
    index: &VaultIndex,
    headers: &HeaderMap,
    method: &Method,
    path_and_query: &str,
    body: &[u8],
) -> Result<Option<u64>> {
    let device = DeviceClaim::from_headers(headers).map(|c| c.device);
    let removed = device.ok().and_then(|d| index.removed(d));
    let Some((at, keys)) = removed else {
        authorize(
            state,
            index,
            headers,
            method,
            path_and_query,
            body,
            caps::READ,
        )
        .await?;
        return Ok(None);
    };
    if state.oidc.account(headers).await?.key != index.account {
        return Err(Problem::not_found());
    }
    let claim = DeviceClaim::from_headers(headers)?;
    signed(state, &claim, &keys, method, path_and_query, body).await?;
    Ok(Some(at))
}
