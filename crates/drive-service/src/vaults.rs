//! The authority of each vault as the service knows it: the bootstrap and
//! every accepted revision, verified with the same rules as every reader.
//! The service checks signatures and grants with public keys only.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, Method};
use drive_archive::history::{check_child, AuthorityState};
use drive_archive::model::{caps, Bootstrap, OpenedRevision, Revision};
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
        Ok((next, caps))
    }

    /// Checks a continuation on an earlier accepted revision that gives up
    /// the present head, and returns the index after it. Its signer is an
    /// owner device on both sides: on the kept part, and at the head that it
    /// gives up, so that a removed device cannot undo its removal.
    pub async fn instead(
        &self,
        db: &PgPool,
        opened: &OpenedRevision,
    ) -> Result<std::result::Result<Self, String>> {
        let rev = &opened.revision;
        let names = rev.continuation.as_ref().is_some_and(|c| {
            (c.abandoned_number, c.abandoned_digest) == (self.accepted_number, self.accepted_digest)
        });
        if !names || rev.number <= 1 || rev.number > self.accepted_number {
            return Ok(Err("the revision does not give up the present head".into()));
        }
        let owner = self
            .device_keys(rev.signer_device, caps::MANAGE, rev.created_at)
            .contains(&opened.signer_key);
        if !owner {
            return Ok(Err(
                "the signer is no owner device at the present head".into()
            ));
        }
        let Some(before) = Self::load_until(db, self.vault, rev.number - 1).await? else {
            return Err(Problem::not_found());
        };
        Ok(before.after(opened).and_then(|(next, held)| {
            (held & caps::MANAGE != 0)
                .then_some(next)
                .ok_or_else(|| "the signer is no owner device".into())
        }))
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

    /// Fences the open uploads of the devices that may not add to the vault
    /// any more, in the transaction that accepts the revisions up to this
    /// index. A grant that ran out can be given again, so its uploads stay.
    pub async fn fence_removed(
        &self,
        db: &mut sqlx::PgConnection,
    ) -> std::result::Result<(), sqlx::Error> {
        let devices: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT DISTINCT device_id FROM upload_sessions WHERE vault_id = $1 AND state = 'open'",
        )
        .bind(self.vault.0.as_slice())
        .fetch_all(&mut *db)
        .await?;
        let gone: Vec<Vec<u8>> = devices
            .into_iter()
            .filter(|d| {
                Id::from_slice(d).is_ok_and(|d| self.device_keys(d, caps::CONTRIBUTE, 0).is_empty())
            })
            .collect();
        if !gone.is_empty() {
            sqlx::query(
                "UPDATE upload_sessions SET state = 'fenced' WHERE vault_id = $1 \
                 AND state = 'open' AND device_id = ANY($2)",
            )
            .bind(self.vault.0.as_slice())
            .bind(&gone)
            .execute(&mut *db)
            .await?;
        }
        Ok(())
    }

    /// Loads a vault from the database and verifies its accepted history.
    pub async fn load(db: &PgPool, vault: Id) -> Result<Option<Self>> {
        Self::load_until(db, vault, i64::MAX as u64).await
    }

    /// The index as it was after revision `last`.
    pub(crate) async fn load_until(db: &PgPool, vault: Id, last: u64) -> Result<Option<Self>> {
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
        let rows = sqlx::query(
            "SELECT bytes FROM revisions WHERE vault_id = $1 AND number <= $2 ORDER BY number",
        )
        .bind(vault.0.as_slice())
        .bind(last as i64)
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

/// Takes every revision from the number of a continuation on out of the
/// accepted history. The caller adds the continuation in the same
/// transaction.
pub async fn give_up(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    vault: Id,
    from: u64,
) -> std::result::Result<(), sqlx::Error> {
    for sql in [
        "INSERT INTO abandoned_revisions (vault_id, digest, number, by_number, bytes, record_key, \
         signer_device) SELECT vault_id, digest, number, $2, bytes, record_key, signer_device \
         FROM revisions WHERE vault_id = $1 AND number >= $2 ON CONFLICT DO NOTHING",
        "DELETE FROM export_jobs WHERE vault_id = $1 AND number >= $2",
        "DELETE FROM revisions WHERE vault_id = $1 AND number >= $2",
        "UPDATE replica_progress SET covered = least(covered, $2 - 1) WHERE vault_id = $1",
    ] {
        sqlx::query(sql)
            .bind(vault.0.as_slice())
            .bind(from as i64)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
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

    /// Removes the entries that requests for unknown vaults left. An entry
    /// that somebody holds stays: its lock counts.
    pub fn forget_unknown(&self) {
        self.map.lock().expect("vault map").retain(|_, slot| {
            Arc::strong_count(slot) > 1 || slot.try_lock().is_ok_and(|s| s.is_some())
        });
    }
}

/// An account and a device that a request authenticated, for one vault.
pub struct Authorized {
    pub account: Account,
    pub device: Id,
    /// None for the owner of the vault.
    pub member: Option<crate::members::Member>,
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

pub(crate) fn no_grant() -> Problem {
    Problem::new(
        axum::http::StatusCode::FORBIDDEN,
        "grantDenied",
        "this device holds no current grant for the operation",
    )
}

/// Authenticates the account and the device of a request for a vault.
/// The device must hold every capability of `need`. A vault of another
/// account is not found, unless the account is a member of it: then the role
/// and the approval of this device for this person count beside the grant.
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
    let member = crate::members::standing(state, index.vault, &index.account, &account).await?;
    let claim = DeviceClaim::from_headers(headers)?;
    if let Some(m) = &member {
        if need & !m.caps != 0
            || !crate::members::holds(state, index.vault, m.id, claim.device).await?
        {
            return Err(no_grant());
        }
    }
    let now = crate::now();
    let keys = index.device_keys(claim.device, need, now);
    if keys.is_empty() {
        return Err(no_grant());
    }
    signed(state, &claim, &keys, method, path_and_query, body, now).await?;
    // To the minute, so that parallel requests of a device do not wait for
    // one row.
    sqlx::query(
        "INSERT INTO devices_seen (vault_id, device_id, last_seen) \
         SELECT $1, $2, now() WHERE NOT EXISTS (SELECT 1 FROM devices_seen \
           WHERE vault_id = $1 AND device_id = $2 \
           AND last_seen > now() - interval '1 minute') \
         ON CONFLICT (vault_id, device_id) DO UPDATE SET last_seen = now()",
    )
    .bind(index.vault.0.as_slice())
    .bind(claim.device.0.as_slice())
    .execute(&state.db)
    .await?;
    Ok(Authorized {
        account,
        device: claim.device,
        member,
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
    now: u64,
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
                now,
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

/// Authorizes a read of the signed history. A device that a revision removed
/// may still read up to that revision, so that it learns of its removal from
/// the history and not from the word of the service: the answer is then the
/// number of that revision.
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
    let account = state.oidc.account(headers).await?;
    let claim = DeviceClaim::from_headers(headers)?;
    if account.key != index.account
        && !crate::members::held(state, index.vault, &account, claim.device).await?
    {
        return Err(Problem::not_found());
    }
    signed(
        state,
        &claim,
        &keys,
        method,
        path_and_query,
        body,
        crate::now(),
    )
    .await?;
    Ok(Some(at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_vaults_leave_nothing() {
        let vaults = Vaults::default();
        for _ in 0..10_000 {
            vaults.slot(Id::random());
        }
        let held = vaults.slot(Id::random());
        vaults.forget_unknown();
        assert_eq!(vaults.map.lock().unwrap().len(), 1);
        drop(held);
        vaults.forget_unknown();
        assert!(vaults.map.lock().unwrap().is_empty());
    }
}
