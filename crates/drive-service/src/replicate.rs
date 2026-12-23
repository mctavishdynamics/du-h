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
use crate::storage::{verify_read_back, StorageAdapter};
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

/// The items that revision `number` of `vault` adds to a root, in the order
/// of copying: objects, manifests, the bootstrap with revision 1, and the
/// revision record last.
async fn items_of(
    state: &AppState,
    vault: Id,
    number: i64,
) -> std::result::Result<Vec<Item>, String> {
    let row = sqlx::query(
        "SELECT r.bytes, r.digest, r.record_key, v.bootstrap, v.bootstrap_digest \
         FROM revisions r JOIN vaults v ON v.vault_id = r.vault_id \
         WHERE r.vault_id = $1 AND r.number = $2 AND r.state = 'visible'",
    )
    .bind(vault.0.as_slice())
    .bind(number)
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

async fn record(
    state: &AppState,
    target: &str,
    vault: Id,
    key: &str,
    length: u64,
    digest: &Digest,
) -> std::result::Result<(), String> {
    sqlx::query(
        "INSERT INTO replicas (target_id, key, vault_id, length, digest) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (target_id, key) DO UPDATE SET verified_at = now()",
    )
    .bind(target)
    .bind(key)
    .bind(vault.0.as_slice())
    .bind(length as i64)
    .bind(digest.0.as_slice())
    .execute(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Reads the exact bytes of an item from the first target that holds them,
/// the primary first. A copy with other bytes never counts.
pub(crate) async fn read_source(
    state: &AppState,
    except: &str,
    item: &Item,
) -> std::result::Result<Bytes, String> {
    let limit = item.length.unwrap_or(RECORD_LIMIT);
    let mut last = format!("no target holds {}", item.key);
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
            Err(e) => last = format!("target {}: {e}", t.target_id()),
        }
    }
    match from_database(state, item).await? {
        Some(b) => Ok(b),
        None => Err(last),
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
async fn copy_item(
    state: &AppState,
    target: &dyn StorageAdapter,
    vault: Id,
    item: &Item,
) -> std::result::Result<(), String> {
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
            return record(state, tid, vault, &item.key, l, &item.digest).await;
        }
        _ => match read_source(state, tid, item).await {
            Ok(b) => b,
            // A plan deleted it after the revision that needed it.
            Err(_) if crate::gc::deleted_by_plan(state, &item.key).await? => return Ok(()),
            Err(e) => return Err(e),
        },
    };
    target
        .write_new(&item.key, bytes.clone())
        .await
        .map_err(|e| format!("target {tid}: {}: {e}", item.key))?;
    fault::point("after-replica-write");
    if !verify_read_back(target, &item.key, bytes.len() as u64, &item.digest)
        .await
        .map_err(|e| e.to_string())?
    {
        return Err(format!("target {tid}: {} did not read back", item.key));
    }
    record(
        state,
        tid,
        vault,
        &item.key,
        bytes.len() as u64,
        &item.digest,
    )
    .await
}

/// Advances one vault on one target as far as visible history goes.
async fn advance(
    state: &AppState,
    vault: Id,
    target: &Arc<dyn StorageAdapter>,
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
             WHERE vault_id = $1 AND state = 'visible'), 0) \
         RETURNING covered, lease_epoch",
    )
    .bind(vault.0.as_slice())
    .bind(&tid)
    .bind(LEASE_SECONDS)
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
                "SELECT count(*) FROM revisions WHERE vault_id = $1 AND number = $2 AND state = 'visible'",
            )
            .bind(vault.0.as_slice())
            .bind(next)
            .fetch_one(&state.db)
            .await
            .map_err(|e| e.to_string())?;
            if visible == 0 {
                return Ok(());
            }
            for item in items_of(state, vault, next).await? {
                copy_item(state, target.as_ref(), vault, &item).await?;
            }
            fault::point("before-coverage");
            // The lease epoch fences a stale replicator.
            let moved = sqlx::query(
                "UPDATE replica_progress SET covered = $3, last_error = NULL, attempts = 0, \
                 lease_until = now() + make_interval(secs => $5) \
                 WHERE vault_id = $1 AND target_id = $2 AND lease_epoch = $4 AND covered = $3 - 1",
            )
            .bind(vault.0.as_slice())
            .bind(&tid)
            .bind(next)
            .bind(epoch)
            .bind(LEASE_SECONDS)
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
                 lease_until = now() + make_interval(secs => least(300, power(2, least(attempts, 9)))) \
                 WHERE vault_id = $1 AND target_id = $2 AND lease_epoch = $3",
            )
            .bind(vault.0.as_slice())
            .bind(&tid)
            .bind(epoch)
            .bind(e)
            .execute(&state.db)
            .await
            .map_err(|e| e.to_string())?;
        }
    }
    result
}

/// Copies the snapshots and checkpoints of covered revisions. A copy is
/// idempotent, so it needs no lease.
async fn copy_extra(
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
        copy_item(state, target.as_ref(), vault, &item).await?;
    }
    Ok(())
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
            first_error.get_or_insert(e);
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

/// Advances every vault on every target other than the primary.
pub async fn run_once(state: &AppState) -> std::result::Result<(), String> {
    let vaults: Vec<Vec<u8>> = sqlx::query_scalar("SELECT vault_id FROM vaults ORDER BY vault_id")
        .fetch_all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let mut first_error = None;
    for v in vaults {
        let vault = Id::from_slice(&v).map_err(|e| e.message)?;
        for target in state.targets.iter().skip(1) {
            if let Err(e) = advance(state, vault, target).await {
                first_error.get_or_insert(e);
            }
            if let Err(e) = copy_extra(state, vault, target).await {
                first_error.get_or_insert(e);
            }
            if let Err(e) = copy_derivatives(state, vault, target).await {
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
    sqlx::query("UPDATE replica_progress SET lease_until = NULL")
        .execute(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn worker(state: SharedState) {
    if state.targets.len() < 2 {
        return;
    }
    // Also after a panic, whose lease nobody holds.
    if let Err(e) = reconcile(&state).await {
        tracing::warn!("replication: {e}");
    }
    loop {
        state.round("replicate");
        if let Err(e) = run_once(&state).await {
            tracing::debug!("replication: {e}");
        }
        tokio::select! {
            _ = state.replicate_notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
    }
}

// -- getCoverage, confirmCoverage ----------------------------------------------------

fn role(state: &AppState, i: usize) -> &'static str {
    if i == 0 {
        "primary"
    } else if state.replica[i] {
        "replica"
    } else {
        "root"
    }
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
             extract(epoch from confirmed_at)::bigint, confirmed_device, confirmed_sampled \
             FROM replica_progress WHERE vault_id = $1 AND target_id = $2",
        )
        .bind(vault.0.as_slice())
        .bind(tid)
        .fetch_optional(&state.db)
        .await?;
        let covered = if i == 0 {
            head
        } else {
            row.as_ref().map(|r| r.get::<i64, _>(0)).unwrap_or(0)
        };
        let (pending_objects, pending_bytes): (i64, i64) = if i == 0 {
            (0, 0)
        } else {
            let r = sqlx::query(
                "SELECT count(*), coalesce(sum(c.length), 0)::bigint FROM receipts c \
                 JOIN manifests m ON m.session_id = c.session_id \
                 WHERE m.vault_id = $1 AND m.visible AND NOT EXISTS (SELECT 1 FROM replicas x \
                   WHERE x.target_id = $2 AND x.key = $3 || encode(c.object_id, 'hex')) \
                 AND NOT EXISTS (SELECT 1 FROM deletion_log d WHERE d.key = $3 || encode(c.object_id, 'hex') \
                   AND d.result IN ('deleted', 'absent'))",
            )
            .bind(vault.0.as_slice())
            .bind(tid)
            .bind(&prefix)
            .fetch_one(&state.db)
            .await?;
            (r.get(0), r.get(1))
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
               coalesce(c.copied, 0), coalesce(c.repaired, 0), coalesce(c.lost, 0), coalesce(c.unreadable, 0) \
             FROM (SELECT 1) one LEFT JOIN target_health h ON h.target_id = $1 \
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
            last_error: row.and_then(|r| r.get(1)),
            failing_since: seen.get::<Option<i64>, _>(0).map(|s| s as u64),
            check: seen.get::<Option<i64>, _>(1).map(|at| wire::TargetCheck {
                at: at as u64,
                checked: seen.get::<i64, _>(2) as u64,
                copied: seen.get::<i64, _>(3) as u64,
                repaired: seen.get::<i64, _>(4) as u64,
                lost: seen.get::<i64, _>(5) as u64,
                unreadable: seen.get::<i64, _>(6) as u64,
            }),
        });
    }
    let mut db = state.db.acquire().await?;
    Ok(wire::Coverage {
        head: head as u64,
        targets,
        usage: Some(crate::transfer::usage_of(state, &mut db, vault).await?),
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
    crate::catalog::reader(&state, vault, &method, &uri, &headers, &[], caps::READ).await?;
    Ok(Json(coverage_of(&state, vault).await?))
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
    if !state.targets.iter().any(|t| t.target_id() == req.target_id) {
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
    Ok((StatusCode::OK, Json(coverage_of(&state, vault).await?)))
}
