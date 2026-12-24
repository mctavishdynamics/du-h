//! Replication: the copy of every visible revision to every target other
//! than the primary, in revision order. For each revision the replicator
//! copies the objects and manifests that it references, then the bootstrap
//! with revision 1, then the revision record, and checks each copy by a read
//! back. A target's coverage is the highest revision copied this way. It is
//! provisional until a client confirms it through its own read path.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes as BodyBytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::Json;
use bytes::Bytes;
use drive_archive::model::{caps, Revision};
use drive_archive::{layout, Digest, Id};
use drive_protocol as wire;
use sqlx::Row;

use crate::problem::{Problem, Result};
use crate::storage::{verify_read_back, StorageAdapter, StorageError};
use crate::vaults::{authorize, index_of};
use crate::{fault, parse_id, path_and_query, AppState, SharedState};

const LEASE_SECONDS: f64 = 120.0;
/// The largest record; objects have their exact length from receipts.
pub(crate) const RECORD_LIMIT: u64 = 64 * 1024 * 1024;

/// One object or record that a revision needs in a root.
pub(crate) struct Item {
    pub key: String,
    /// Known for objects; a record is checked by its digest alone.
    pub length: Option<u64>,
    pub digest: Digest,
}

/// Why an item was not copied.
pub(crate) enum Failed {
    /// Every target answered, and none has the right bytes.
    Missing(String),
    Other(String),
}

impl From<String> for Failed {
    fn from(why: String) -> Self {
        Failed::Other(why)
    }
}

impl Failed {
    fn why(self) -> String {
        match self {
            Failed::Missing(why) | Failed::Other(why) => why,
        }
    }
}

/// How far a target follows the history, and with what.
#[derive(Clone, Copy)]
pub(crate) struct Way {
    /// It takes revisions that are not visible yet, which wait for it.
    pub ahead: bool,
    /// It gets every object, also where the operator spreads them.
    pub whole: bool,
    /// The longest pause after failures, in seconds.
    pub pause: f64,
}

/// The items that revision `number` of `vault` adds to a root, in the order
/// of copying: objects, manifests, the bootstrap with revision 1, and the
/// revision record last.
async fn items_of(
    state: &AppState,
    vault: Id,
    number: i64,
    ahead: bool,
) -> std::result::Result<Vec<Item>, String> {
    let row = sqlx::query(
        "SELECT r.bytes, r.digest, r.record_key, v.bootstrap, v.bootstrap_digest \
         FROM revisions r JOIN vaults v ON v.vault_id = r.vault_id \
         WHERE r.vault_id = $1 AND r.number = $2 AND (r.state = 'visible' OR $3)",
    )
    .bind(vault.0.as_slice())
    .bind(number)
    .bind(ahead)
    .fetch_one(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    let bytes: Vec<u8> = row.get(0);
    let opened = Revision::open(&bytes).map_err(|e| e.message)?;
    let mut objects = Vec::new();
    let mut manifests = Vec::new();
    for d in &opened.revision.manifest_digests {
        let m = sqlx::query(
            "SELECT record_key, session_id FROM manifests WHERE vault_id = $1 AND digest = $2",
        )
        .bind(vault.0.as_slice())
        .bind(d.0.as_slice())
        .fetch_optional(&state.db)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("manifest {} of revision {number} is not stored", d.short()))?;
        let session: Vec<u8> = m.get(1);
        let receipts = sqlx::query(
            "SELECT object_id, length, digest FROM receipts WHERE session_id = $1 \
             ORDER BY segment_index",
        )
        .bind(&session)
        .fetch_all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
        for r in receipts {
            let object = Id::from_slice(&r.get::<Vec<u8>, _>(0)).map_err(|e| e.message)?;
            objects.push(Item {
                key: layout::object_key(&vault, &object),
                length: Some(r.get::<i64, _>(1) as u64),
                digest: Digest::from_slice(&r.get::<Vec<u8>, _>(2)).map_err(|e| e.message)?,
            });
        }
        manifests.push(Item {
            key: m.get(0),
            length: None,
            digest: *d,
        });
    }
    let mut out = objects;
    out.extend(manifests);
    if number == 1 {
        let b: Vec<u8> = row.get(3);
        out.push(Item {
            key: layout::bootstrap_key(&vault),
            length: Some(b.len() as u64),
            digest: Digest::from_slice(&row.get::<Vec<u8>, _>(4)).map_err(|e| e.message)?,
        });
    }
    out.push(Item {
        key: row.get(2),
        length: Some(bytes.len() as u64),
        digest: Digest::from_slice(&row.get::<Vec<u8>, _>(1)).map_err(|e| e.message)?,
    });
    Ok(out)
}

pub(crate) async fn recorded(
    state: &AppState,
    target: &str,
    key: &str,
) -> std::result::Result<bool, String> {
    let n: i64 =
        sqlx::query_scalar("SELECT count(*) FROM replicas WHERE target_id = $1 AND key = $2")
            .bind(target)
            .bind(key)
            .fetch_one(&state.db)
            .await
            .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

/// Lists a copy that was read back.
pub(crate) async fn record(
    state: &AppState,
    target: &str,
    vault: Id,
    key: &str,
    length: u64,
    digest: &Digest,
) -> std::result::Result<(), String> {
    let mut db = state.db.acquire().await.map_err(|e| e.to_string())?;
    record_in(&mut db, target, vault, key, length, digest)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn record_in(
    db: &mut sqlx::PgConnection,
    target: &str,
    vault: Id,
    key: &str,
    length: u64,
    digest: &Digest,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO replicas (target_id, key, vault_id, length, digest) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (target_id, key) DO UPDATE SET verified_at = now()",
    )
    .bind(target)
    .bind(key)
    .bind(vault.0.as_slice())
    .bind(length as i64)
    .bind(digest.0.as_slice())
    .execute(db)
    .await?;
    Ok(())
}

/// Reads the exact bytes of an item from the first target that holds them,
/// the primary first. A copy with other bytes never counts.
pub(crate) async fn read_source(
    state: &AppState,
    except: &str,
    item: &Item,
) -> std::result::Result<Bytes, Failed> {
    let limit = item.length.unwrap_or(RECORD_LIMIT);
    let mut last = format!("no target holds {}", item.key);
    let mut away = false;
    for t in &state.targets {
        if t.target_id() == except {
            continue;
        }
        match t.read(&item.key, limit).await {
            Ok(Some(b))
                if Digest::of(&b) == item.digest
                    && item.length.is_none_or(|l| l == b.len() as u64) =>
            {
                return Ok(b)
            }
            Ok(Some(_)) => last = format!("target {}: {} is damaged", t.target_id(), item.key),
            Ok(None) => last = format!("target {}: {} is missing", t.target_id(), item.key),
            Err(e) => {
                away |= matches!(e, StorageError::Failed(_));
                last = format!("target {}: {e}", t.target_id());
            }
        }
    }
    match from_database(state, item).await? {
        Some(b) => Ok(b),
        None if away => Err(Failed::Other(last)),
        None => Err(Failed::Missing(last)),
    }
}

/// The bytes of a signed record that the database keeps too.
async fn from_database(
    state: &AppState,
    item: &Item,
) -> std::result::Result<Option<Bytes>, String> {
    let kept: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT bytes FROM revisions WHERE digest = $1 AND record_key = $2 \
         UNION ALL SELECT bytes FROM extra_records WHERE digest = $1 AND record_key = $2 \
         UNION ALL SELECT bytes FROM abandoned_revisions WHERE digest = $1 AND record_key = $2 \
         UNION ALL SELECT bytes FROM manifests \
           WHERE digest = $1 AND record_key = $2 AND bytes IS NOT NULL \
         UNION ALL SELECT bootstrap FROM vaults WHERE bootstrap_digest = $1",
    )
    .bind(item.digest.0.as_slice())
    .bind(&item.key)
    .fetch_all(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(kept
        .into_iter()
        .find(|b| Digest::of(b) == item.digest)
        .map(Bytes::from))
}

/// Copies one item to `target` and checks the copy.
pub(crate) async fn copy_item(
    state: &AppState,
    target: &dyn StorageAdapter,
    vault: Id,
    item: &Item,
) -> std::result::Result<(), Failed> {
    state.round("replicate");
    fault::panic_once("panic-in-replication");
    let tid = target.target_id();
    if recorded(state, tid, &item.key).await? {
        return Ok(());
    }
    // An earlier attempt may have written it before it could record it.
    let bytes = match item.length {
        Some(l)
            if verify_read_back(target, &item.key, l, &item.digest)
                .await
                .map_err(|e| e.to_string())? =>
        {
            return Ok(record(state, tid, vault, &item.key, l, &item.digest).await?);
        }
        _ => match read_source(state, tid, item).await {
            Ok(b) => b,
            // A plan deleted it after the revision that needed it.
            Err(_) if crate::gc::deleted_by_plan(state, &item.key).await? => return Ok(()),
            Err(e) => return Err(e),
        },
    };
    crate::quotas::copy_fits(state, tid, &item.key, bytes.len() as u64).await?;
    target
        .write_new(&item.key, bytes.clone())
        .await
        .map_err(|e| format!("target {tid}: {}: {e}", item.key))?;
    fault::point("after-replica-write");
    if !verify_read_back(target, &item.key, bytes.len() as u64, &item.digest)
        .await
        .map_err(|e| e.to_string())?
    {
        return Err(format!("target {tid}: {} did not read back", item.key).into());
    }
    let recorded = record(
        state,
        tid,
        vault,
        &item.key,
        bytes.len() as u64,
        &item.digest,
    )
    .await;
    Ok(recorded?)
}

/// Copies what later revisions need while an earlier one waits for an object
/// that no target has. Their records stay behind, since a record promises the
/// history before it: coverage does not move. What is missing everywhere is
/// noted, for the alert and for the plan that can explain it.
async fn copy_ahead(
    state: &AppState,
    target: &dyn StorageAdapter,
    vault: Id,
    way: Way,
) -> std::result::Result<(), String> {
    let tid = target.target_id();
    let rows = sqlx::query(
        "SELECT i.key, i.length, i.digest FROM ( \
           SELECT $3 || encode(c.object_id, 'hex') AS key, c.length, c.digest, 0 AS part, c.verified_at AS at \
             FROM manifests m JOIN receipts c ON c.session_id = m.session_id \
             WHERE m.vault_id = $1 AND m.visible \
           UNION ALL SELECT record_key, NULL, digest, 1, NULL FROM manifests \
             WHERE vault_id = $1 AND visible) i \
         WHERE (i.part = 1 OR NOT $4) \
           AND NOT EXISTS (SELECT 1 FROM replicas r WHERE r.target_id = $2 AND r.key = i.key) \
           AND NOT EXISTS (SELECT 1 FROM deletion_log d WHERE d.key = i.key \
             AND d.result IN ('deleted', 'absent')) \
         ORDER BY i.part, i.at",
    )
    .bind(vault.0.as_slice())
    .bind(tid)
    .bind(format!("{}{}/", layout::OBJECTS_PREFIX, vault.hex()))
    .bind(state.places() && !way.whole)
    .fetch_all(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    let mut missing: Vec<String> = Vec::new();
    for r in rows {
        let item = Item {
            key: r.get(0),
            length: r.get::<Option<i64>, _>(1).map(|l| l as u64),
            digest: Digest::from_slice(&r.get::<Vec<u8>, _>(2)).map_err(|e| e.message)?,
        };
        match copy_item(state, target, vault, &item).await {
            Ok(()) => {}
            Err(Failed::Missing(_)) => missing.push(item.key),
            Err(Failed::Other(why)) => return Err(why),
        }
    }
    note_missing(state, vault, tid, &missing).await
}

/// Keeps which objects of a vault a target lacks for good.
async fn note_missing(
    state: &AppState,
    vault: Id,
    target: &str,
    keys: &[String],
) -> std::result::Result<(), String> {
    let mut tx = state.db.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        "DELETE FROM missing_objects WHERE vault_id = $1 AND target_id = $2 AND key <> ALL($3)",
    )
    .bind(vault.0.as_slice())
    .bind(target)
    .bind(keys)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO missing_objects (vault_id, target_id, key) \
         SELECT $1, $2, unnest($3::text[]) ON CONFLICT DO NOTHING",
    )
    .bind(vault.0.as_slice())
    .bind(target)
    .bind(keys)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())
}

/// Advances one vault on one target as far as visible history goes.
pub(crate) async fn advance(
    state: &AppState,
    vault: Id,
    target: &Arc<dyn StorageAdapter>,
    way: Way,
) -> std::result::Result<(), String> {
    let tid = target.target_id().to_string();
    sqlx::query(
        "INSERT INTO replica_progress (vault_id, target_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(vault.0.as_slice())
    .bind(&tid)
    .execute(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    let Some(lease) = sqlx::query(
        "UPDATE replica_progress SET lease_epoch = lease_epoch + 1, \
         lease_until = now() + make_interval(secs => $3), attempts = attempts + 1 \
         WHERE vault_id = $1 AND target_id = $2 AND (lease_until IS NULL OR lease_until < now()) \
         AND covered < coalesce((SELECT max(number) FROM revisions \
             WHERE vault_id = $1 AND (state = 'visible' OR $4)), 0) \
         RETURNING covered, lease_epoch",
    )
    .bind(vault.0.as_slice())
    .bind(&tid)
    .bind(LEASE_SECONDS)
    .bind(way.ahead)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| e.to_string())?
    else {
        return Ok(());
    };
    let mut covered: i64 = lease.get(0);
    let epoch: i64 = lease.get(1);
    let result = async {
        loop {
            let next = covered + 1;
            let visible: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM revisions WHERE vault_id = $1 AND number = $2 \
                 AND (state = 'visible' OR $3)",
            )
            .bind(vault.0.as_slice())
            .bind(next)
            .bind(way.ahead)
            .fetch_one(&state.db)
            .await
            .map_err(|e| e.to_string())?;
            if visible == 0 {
                return Ok(());
            }
            let mut items = items_of(state, vault, next, way.ahead).await?;
            // The record of the revision itself.
            let copied = items.last().map(|i| i.digest.0.to_vec());
            if state.places() && !way.whole {
                // The filler copies the objects to where they belong.
                items.retain(|i| !i.key.starts_with(layout::OBJECTS_PREFIX));
            }
            for item in items {
                match copy_item(state, target.as_ref(), vault, &item).await {
                    Ok(()) => {}
                    Err(Failed::Other(why)) => return Err(why),
                    Err(Failed::Missing(why)) => {
                        copy_ahead(state, target.as_ref(), vault, way).await?;
                        return Err(why);
                    }
                }
            }
            fault::point("before-coverage");
            // The lease epoch fences a stale replicator.
            let moved = sqlx::query(
                "UPDATE replica_progress SET covered = $3, last_error = NULL, attempts = 0, \
                 lease_until = now() + make_interval(secs => $5) \
                 WHERE vault_id = $1 AND target_id = $2 AND lease_epoch = $4 AND covered = $3 - 1 \
                 AND EXISTS (SELECT 1 FROM revisions WHERE vault_id = $1 AND number = $3 AND digest = $6)",
            )
            .bind(vault.0.as_slice())
            .bind(&tid)
            .bind(next)
            .bind(epoch)
            .bind(LEASE_SECONDS)
            .bind(copied)
            .execute(&state.db)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected();
            if moved == 0 {
                return Err("another replicator took over".to_string());
            }
            covered = next;
        }
    }
    .await;
    match &result {
        Ok(()) => {
            note_missing(state, vault, &tid, &[]).await?;
            sqlx::query(
                "UPDATE replica_progress SET lease_until = NULL \
                 WHERE vault_id = $1 AND target_id = $2 AND lease_epoch = $3",
            )
            .bind(vault.0.as_slice())
            .bind(&tid)
            .bind(epoch)
            .execute(&state.db)
            .await
            .map_err(|e| e.to_string())?;
        }
        Err(e) => {
            tracing::warn!("replication of vault {vault} to {tid}: {e}");
            sqlx::query(
                "UPDATE replica_progress SET last_error = $4, \
                 lease_until = now() + make_interval(secs => least($5, power(2, least(attempts, 9)))) \
                 WHERE vault_id = $1 AND target_id = $2 AND lease_epoch = $3",
            )
            .bind(vault.0.as_slice())
            .bind(&tid)
            .bind(epoch)
            .bind(e)
            .bind(way.pause)
            .execute(&state.db)
            .await
            .map_err(|e| e.to_string())?;
        }
    }
    result
}

/// Copies the snapshots and checkpoints of covered revisions. A copy is
/// idempotent, so it needs no lease.
pub(crate) async fn copy_extra(
    state: &AppState,
    vault: Id,
    target: &Arc<dyn StorageAdapter>,
) -> std::result::Result<(), String> {
    let covered: i64 = sqlx::query_scalar(
        "SELECT coalesce((SELECT covered FROM replica_progress WHERE vault_id = $1 AND target_id = $2), 0)",
    )
    .bind(vault.0.as_slice())
    .bind(target.target_id())
    .fetch_one(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    for (key, bytes, digest) in
        crate::records::pending_for(state, vault, target.target_id(), covered).await?
    {
        let item = Item {
            key,
            length: Some(bytes.len() as u64),
            digest,
        };
        copy_item(state, target.as_ref(), vault, &item)
            .await
            .map_err(Failed::why)?;
    }
    Ok(())
}

/// Copies what follows no revision, with a growing pause after a failure.
async fn copy_beside(
    state: &AppState,
    vault: Id,
    target: &Arc<dyn StorageAdapter>,
) -> std::result::Result<(), String> {
    let tid = target.target_id();
    let row = sqlx::query(
        "SELECT extra_error, coalesce(extra_after > now(), false) FROM replica_progress \
         WHERE vault_id = $1 AND target_id = $2",
    )
    .bind(vault.0.as_slice())
    .bind(tid)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    let (before, pause): (Option<String>, bool) =
        row.map_or((None, false), |r| (r.get(0), r.get(1)));
    if pause {
        return Ok(());
    }
    let records = copy_extra(state, vault, target).await;
    let result = records.and(copy_derivatives(state, vault, target).await);
    let error = result.as_ref().err();
    if error.is_none() && before.is_none() {
        return Ok(());
    }
    if let Some(e) = error.filter(|e| Some(*e) != before.as_ref()) {
        tracing::warn!("copies of previews and snapshots to {tid}: {e}");
    }
    sqlx::query(
        "UPDATE replica_progress SET extra_error = $3, \
         extra_attempts = CASE WHEN $3::text IS NULL THEN 0 ELSE extra_attempts + 1 END, \
         extra_after = CASE WHEN $3::text IS NOT NULL THEN \
           now() + make_interval(secs => least(300, power(2, least(extra_attempts + 1, 9)))) END \
         WHERE vault_id = $1 AND target_id = $2",
    )
    .bind(vault.0.as_slice())
    .bind(tid)
    .bind(error)
    .execute(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    result
}

/// Copies the derivatives that a target lacks. They follow no revision.
async fn copy_derivatives(
    state: &AppState,
    vault: Id,
    target: &Arc<dyn StorageAdapter>,
) -> std::result::Result<(), String> {
    let rows = sqlx::query(
        "SELECT s.record_key, s.digest FROM sidecars s WHERE s.vault_id = $1 AND NOT EXISTS \
         (SELECT 1 FROM replicas r WHERE r.target_id = $2 AND r.key = s.record_key) \
         ORDER BY s.published_at",
    )
    .bind(vault.0.as_slice())
    .bind(target.target_id())
    .fetch_all(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    let mut first_error = None;
    for r in rows {
        let item = Item {
            key: r.get(0),
            length: None,
            digest: Digest::from_slice(&r.get::<Vec<u8>, _>(1)).map_err(|e| e.message)?,
        };
        let copied = copy_item(state, target.as_ref(), vault, &item).await;
        // A purge in the meantime wins over the copy.
        let still: i64 = sqlx::query_scalar("SELECT count(*) FROM sidecars WHERE record_key = $1")
            .bind(&item.key)
            .fetch_one(&state.db)
            .await
            .map_err(|e| e.to_string())?;
        if still == 0 {
            forget(state, target.as_ref(), &item.key).await?;
        } else if let Err(e) = copied {
            first_error.get_or_insert(e.why());
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Deletes a derivative at a target, also when it is not there.
pub(crate) async fn forget(
    state: &AppState,
    target: &dyn StorageAdapter,
    key: &str,
) -> std::result::Result<(), String> {
    let fail = |e: crate::storage::StorageError| format!("target {}: {e}", target.target_id());
    if target.stat(key).await.map_err(fail)?.is_some() {
        target.delete_exact_replica(key, None).await.map_err(fail)?;
    }
    sqlx::query("DELETE FROM replicas WHERE target_id = $1 AND key = $2")
        .bind(target.target_id())
        .bind(key)
        .execute(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

const REPLICA: Way = Way {
    ahead: false,
    whole: false,
    pause: 300.0,
};

/// Advances every vault on every target other than the primary.
pub async fn run_once(state: &AppState) -> std::result::Result<(), String> {
    let vaults: Vec<Vec<u8>> = sqlx::query_scalar("SELECT vault_id FROM vaults ORDER BY vault_id")
        .fetch_all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let mut first_error = None;
    for v in vaults {
        let vault = Id::from_slice(&v).map_err(|e| e.message)?;
        for (at, target) in state.targets.iter().enumerate().skip(1) {
            if !state.takes(at) {
                continue;
            }
            if let Err(e) = advance(state, vault, target, REPLICA).await {
                first_error.get_or_insert(e);
            }
            if let Err(e) = copy_beside(state, vault, target).await {
                first_error.get_or_insert(e);
            }
        }
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// A lease of a process that died is free again.
pub async fn reconcile(state: &AppState) -> std::result::Result<(), String> {
    sqlx::query("UPDATE replica_progress SET lease_until = NULL, extra_after = NULL")
        .execute(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn worker(state: SharedState) {
    if state.targets.len() < 2 && !state.places() {
        return;
    }
    // Also after a panic, whose lease nobody holds.
    if let Err(e) = reconcile(&state).await {
        tracing::warn!("replication: {e}");
    }
    let mut pace = crate::placement::Pace::default();
    let mut drained = crate::placement::Pace::default();
    loop {
        state.begin_round("replicate");
        if let Err(e) = run_once(&state).await {
            tracing::debug!("replication: {e}");
        }
        if let Err(e) = crate::placement::fill(&state, &mut pace).await {
            tracing::warn!("copies: {e}");
        }
        if let Err(e) = crate::placement::drain(&state, &mut drained).await {
            tracing::warn!("a storage that goes: {e}");
        }
        tokio::select! {
            _ = state.replicate_notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
    }
}

// -- getCoverage, confirmCoverage ----------------------------------------------------

pub(crate) fn role(state: &AppState, i: usize) -> &'static str {
    if i == 0 {
        "primary"
    } else if state.replica[i] {
        "replica"
    } else {
        "root"
    }
}

/// How many objects of visible versions a target does not have, with their
/// bytes, and the first revision that needs one of them.
async fn lacking(
    state: &AppState,
    vault: Id,
    target: &str,
    prefix: &str,
) -> Result<(i64, i64, i64)> {
    Ok(sqlx::query_as(
        "SELECT count(*), coalesce(sum(c.length), 0)::bigint, \
           coalesce(min(coalesce(m.number, 1)), 0) FROM receipts c \
         JOIN manifests m ON m.session_id = c.session_id \
         WHERE m.vault_id = $1 AND m.visible AND NOT EXISTS (SELECT 1 FROM replicas x \
           WHERE x.target_id = $2 AND x.key = $3 || encode(c.object_id, 'hex')) \
         AND NOT EXISTS (SELECT 1 FROM deletion_log d WHERE d.key = $3 || encode(c.object_id, 'hex') \
           AND d.result IN ('deleted', 'absent'))",
    )
    .bind(vault.0.as_slice())
    .bind(target)
    .bind(prefix)
    .fetch_one(&state.db)
    .await?)
}

pub async fn coverage_of(state: &AppState, vault: Id) -> Result<wire::Coverage> {
    let head: i64 = sqlx::query_scalar(
        "SELECT coalesce(max(number), 0) FROM revisions WHERE vault_id = $1 AND state = 'visible'",
    )
    .bind(vault.0.as_slice())
    .fetch_one(&state.db)
    .await?;
    let mut targets = Vec::new();
    let prefix = format!("{}{}/", layout::OBJECTS_PREFIX, vault.hex());
    for (i, t) in state.targets.iter().enumerate() {
        let tid = t.target_id();
        let row = sqlx::query(
            "SELECT covered, last_error, confirmed_number, confirmed_digest, \
             extract(epoch from confirmed_at)::bigint, confirmed_device, confirmed_sampled, \
             extra_error, (SELECT count(*) FROM missing_objects m \
               WHERE m.vault_id = $1 AND m.target_id = $2) \
             FROM replica_progress WHERE vault_id = $1 AND target_id = $2",
        )
        .bind(vault.0.as_slice())
        .bind(tid)
        .fetch_optional(&state.db)
        .await?;
        // Objects of visible versions that this target does not have.
        let (lacks, lacked, first) = if i == 0 && !state.partial(i) {
            (0, 0, 0)
        } else {
            lacking(state, vault, tid, &prefix).await?
        };
        let covered = if i == 0 {
            head
        } else {
            row.as_ref().map(|r| r.get::<i64, _>(0)).unwrap_or(0)
        };
        // Its records can go further than its objects.
        let covered = if state.partial(i) && lacks > 0 {
            covered.min((first - 1).max(0))
        } else {
            covered
        };
        // Where objects are spread, a target owes none that it lacks.
        let (pending_objects, pending_bytes) = if state.placement.spread || !state.takes(i) {
            (0, 0)
        } else {
            (lacks, lacked)
        };
        let confirmed = row.as_ref().and_then(|r| {
            let number: Option<i64> = r.get(2);
            number.map(|n| wire::Confirmation {
                number: n as u64,
                digest: hex::encode(r.get::<Option<Vec<u8>>, _>(3).unwrap_or_default()),
                at: r.get::<Option<i64>, _>(4).unwrap_or(0) as u64,
                device: hex::encode(r.get::<Option<Vec<u8>>, _>(5).unwrap_or_default()),
                sampled: r.get::<Option<i64>, _>(6).unwrap_or(0) as u64,
            })
        });
        let seen = sqlx::query(
            "SELECT extract(epoch FROM h.failing_since)::bigint, \
               extract(epoch FROM c.finished_at)::bigint, coalesce(c.checked, 0), \
               coalesce(c.copied, 0), coalesce(c.repaired, 0), coalesce(c.lost, 0), coalesce(c.unreadable, 0), \
               h.total_bytes, h.free_bytes, \
               (SELECT count(*) FROM unexplained_objects u WHERE NOT EXISTS (SELECT 1 FROM deletion_log d \
                 WHERE d.key = u.key AND d.result IN ('deleted', 'absent'))), \
               coalesce(g.bytes, 0), coalesce(g.objects, 0) \
             FROM (SELECT 1) one LEFT JOIN target_health h ON h.target_id = $1 \
             LEFT JOIN target_usage g ON g.target_id = $1 \
             LEFT JOIN target_checks c ON c.target_id = $1",
        )
        .bind(tid)
        .fetch_one(&state.db)
        .await?;
        targets.push(wire::TargetCoverage {
            target_id: tid.to_string(),
            role: role(state, i).into(),
            kind: t.kind().into(),
            location: t.location(),
            covered: covered as u64,
            lag: (head - covered).max(0) as u64,
            pending_objects: pending_objects as u64,
            pending_bytes: pending_bytes as u64,
            provisional: confirmed.as_ref().is_none_or(|c| c.number < covered as u64),
            confirmed,
            last_error: row.as_ref().and_then(|r| r.get(1)),
            partial: state.partial(i) && lacks > 0,
            state: state.states[i].name().into(),
            drain: crate::placement::drain_of(state, i).await?,
            stored: Some(wire::Stored {
                bytes: seen.get::<i64, _>(10).max(0) as u64,
                objects: seen.get::<i64, _>(11).max(0) as u64,
            }),
            report: crate::qualify::report(&state.db, t.as_ref())
                .await
                .map_err(Problem::internal)?,
            quotas: crate::quotas::shown(state, i)
                .await
                .map_err(Problem::internal)?,
            extra_error: row.as_ref().and_then(|r| r.get(7)),
            missing: row.as_ref().map_or(0, |r| r.get::<i64, _>(8)) as u64,
            space: seen
                .get::<Option<i64>, _>(7)
                .zip(seen.get::<Option<i64>, _>(8))
                .map(|(total, free)| wire::Space {
                    total_bytes: total as u64,
                    free_bytes: free as u64,
                }),
            failing_since: seen.get::<Option<i64>, _>(0).map(|s| s as u64),
            check: seen.get::<Option<i64>, _>(1).map(|at| wire::TargetCheck {
                at: at as u64,
                checked: seen.get::<i64, _>(2) as u64,
                copied: seen.get::<i64, _>(3) as u64,
                repaired: seen.get::<i64, _>(4) as u64,
                lost: seen.get::<i64, _>(5) as u64,
                unreadable: seen.get::<i64, _>(6) as u64,
                unexplained: seen.get::<i64, _>(9) as u64,
            }),
        });
    }
    let placement = crate::placement::info(state, vault).await?;
    let mut db = state.db.acquire().await?;
    targets.extend(crate::customer::coverage(&mut db, vault, head).await?);
    Ok(wire::Coverage {
        head: head as u64,
        targets,
        placement: Some(placement),
        usage: Some(crate::transfer::usage_of(state, &mut db, vault).await?),
        database_backup: Some(crate::health::database_backup(&mut db).await?),
    })
}

/// What of a coverage the asking account learns. A member hears of this vault
/// alone, and an account among several does not hear what the others store.
async fn told(
    state: &AppState,
    vault: Id,
    member: bool,
    c: wire::Coverage,
) -> Result<wire::Coverage> {
    if member {
        return Ok(crate::members::only_this_vault(c));
    }
    if state.hosted.is_none() {
        return Ok(c);
    }
    let mut db = state.db.acquire().await?;
    let owner: Option<String> =
        sqlx::query_scalar("SELECT account FROM vaults WHERE vault_id = $1")
            .bind(vault.0.as_slice())
            .fetch_optional(&mut *db)
            .await?;
    let operator = match owner {
        Some(o) => crate::console::is_administrator(state, &mut db, &o).await?,
        None => false,
    };
    Ok(if operator {
        c
    } else {
        crate::customer::of_one_account(c)
    })
}

pub async fn get_coverage(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Coverage>> {
    let vault = parse_id(&vault)?;
    let member =
        crate::members::by_member(&state, vault, &method, &uri, &headers, caps::READ).await?;
    let c = coverage_of(&state, vault).await?;
    Ok(Json(told(&state, vault, member, c).await?))
}

pub async fn confirm_coverage(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<(StatusCode, Json<wire::Coverage>)> {
    let vault = parse_id(&vault)?;
    let index = {
        let slot = state.vaults.slot(vault);
        let mut slot = slot.lock().await;
        index_of(&state, &mut slot, vault).await?
    };
    let who = authorize(
        &state,
        &index,
        &headers,
        &method,
        &path_and_query(&uri),
        &body,
        caps::READ,
    )
    .await?;
    let req: wire::ConfirmCoverage = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    let own = crate::customer::target_of(&state.db, vault).await?;
    if !state.targets.iter().any(|t| t.target_id() == req.target_id)
        && own.as_ref() != Some(&req.target_id)
    {
        return Err(Problem::bad_request(format!("no target {}", req.target_id)));
    }
    let digest =
        Digest::parse_hex(&req.digest).map_err(|_| Problem::bad_request("not a digest"))?;
    let known: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT digest FROM revisions WHERE vault_id = $1 AND number = $2 AND state = 'visible'",
    )
    .bind(vault.0.as_slice())
    .bind(req.number as i64)
    .fetch_optional(&state.db)
    .await?;
    if known.as_deref() != Some(digest.0.as_slice()) {
        return Err(Problem::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "bindingMismatch",
            "the confirmed revision is not this visible revision",
        ));
    }
    sqlx::query(
        "INSERT INTO replica_progress (vault_id, target_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(vault.0.as_slice())
    .bind(&req.target_id)
    .execute(&state.db)
    .await?;
    sqlx::query(
        "UPDATE replica_progress SET confirmed_number = $3, confirmed_digest = $4, \
         confirmed_at = now(), confirmed_device = $5, confirmed_sampled = $6 \
         WHERE vault_id = $1 AND target_id = $2",
    )
    .bind(vault.0.as_slice())
    .bind(&req.target_id)
    .bind(req.number as i64)
    .bind(digest.0.as_slice())
    .bind(who.device.0.as_slice())
    .bind(req.sampled as i64)
    .execute(&state.db)
    .await?;
    let c = coverage_of(&state, vault).await?;
    let c = told(&state, vault, who.member.is_some(), c).await?;
    Ok((StatusCode::OK, Json(c)))
}
