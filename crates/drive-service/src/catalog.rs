//! The catalog protocol: history reads, vault creation, reservations and
//! commits. A commit is accepted in one short transaction that stores the
//! exact signed bytes and persists an export job.

use std::collections::HashSet;

use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::Json;
use drive_archive::model::{caps, Bootstrap, Revision};
use drive_archive::{layout, Digest, Id};
use drive_protocol as wire;
use futures::{StreamExt, TryStreamExt};
use serde_json::json;
use sqlx::Row;

use crate::auth::Account;
use crate::problem::{Problem, Result};
use crate::vaults::{authorize, authorize_history, give_up, index_of, no_grant, VaultIndex};
use crate::{fault, parse_id, path_and_query, AppState, SharedState};

fn parse_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| Problem::bad_request(format!("the body: {e}")))
}

fn digest_hex(text: &str) -> Result<Digest> {
    Digest::parse_hex(text).map_err(|_| Problem::bad_request(format!("not a digest: {text}")))
}

fn signature_invalid(message: impl Into<String>) -> Problem {
    Problem::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "signatureInvalid",
        message,
    )
}

fn binding_mismatch(message: impl Into<String>) -> Problem {
    Problem::new(StatusCode::UNPROCESSABLE_ENTITY, "bindingMismatch", message)
}

// -- createVault ----------------------------------------------------------------

/// The account of a request, when it may create vaults here.
async fn creator(state: &AppState, headers: &HeaderMap) -> Result<Account> {
    let account = state.oidc.account(headers).await?;
    if state.hosted.is_some() {
        crate::accounts::must_have_storage(state, &account).await?;
        return Ok(account);
    }
    if state
        .oidc
        .owner_subject()
        .is_some_and(|owner| owner != account.subject)
    {
        return Err(Problem::new(
            StatusCode::FORBIDDEN,
            "accountDenied",
            "only the owner account of this deployment creates vaults",
        ));
    }
    Ok(account)
}

/// Where the storage targets are, for the kit and the first revision.
pub async fn get_storage(
    State(state): State<SharedState>,
    headers: HeaderMap,
) -> Result<Json<wire::Storage>> {
    let account = creator(&state, &headers).await?;
    // The storage of the customer comes first in the kit.
    let own = match &state.hosted {
        Some(_) => crate::customer::location(&state, &account.key).await?,
        None => None,
    };
    let arrangement = state.hosted.as_ref().map(|_| {
        let kind = own.as_ref().map(|(kind, _)| kind.as_str());
        kind.unwrap_or("provider").to_string()
    });
    let mut targets: Vec<wire::StorageLocation> = own
        .into_iter()
        .map(|(_, location)| wire::StorageLocation {
            kind: "s3".into(),
            location,
        })
        .collect();
    let of_the_operator = state.targets.iter().map(|t| wire::StorageLocation {
        kind: if t.kind() == "s3" { "s3" } else { "local" }.into(),
        location: t.hint(),
    });
    targets.extend(of_the_operator);
    Ok(Json(wire::Storage {
        targets,
        arrangement,
    }))
}

pub async fn create_vault(
    State(state): State<SharedState>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse> {
    let account = creator(&state, &headers).await?;
    let req: wire::CreateVault = parse_json(&body)?;
    let operation = parse_id(&req.operation_id)?;
    let (bootstrap, bootstrap_digest) = Bootstrap::open(&req.bootstrap)
        .map_err(|e| signature_invalid(format!("the bootstrap: {}", e.message)))?;
    let opened = Revision::open(&req.first_revision)
        .map_err(|e| signature_invalid(format!("the first revision: {}", e.message)))?;
    let rev = &opened.revision;
    if rev.vault_id != bootstrap.vault_id
        || rev.number != 1
        || !rev.operation_ids.contains(&operation)
        || !rev.reservation_id.is_zero()
    {
        return Err(binding_mismatch(
            "the first revision does not bind this vault, number 1 and this operation",
        ));
    }
    let vault = bootstrap.vault_id;
    let slot = state.vaults.slot(vault).lock_owned().await;

    // A repeat returns the existing result; another vault with this
    // identifier is a conflict.
    if let Some(row) = sqlx::query(
        "SELECT v.create_operation, r.digest, r.state FROM vaults v \
         JOIN revisions r ON r.vault_id = v.vault_id AND r.number = 1 WHERE v.vault_id = $1",
    )
    .bind(vault.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    {
        let op: Vec<u8> = row.get(0);
        let digest: Vec<u8> = row.get(1);
        let existing = VaultIndex::load(&state.db, vault).await?;
        if op == operation.0
            && digest == opened.digest.0
            && existing.is_some_and(|i| i.account == account.key)
        {
            let st: String = row.get(2);
            return Ok((
                StatusCode::OK,
                Json(wire::CreatedVault {
                    vault_id: vault.hex(),
                    number: 1,
                    state: st,
                }),
            ));
        }
        return Err(Problem::conflict(
            "vaultExists",
            "a vault with this identifier exists",
        ));
    }

    let fresh = VaultIndex::new(account.key.clone(), bootstrap, bootstrap_digest);
    let (index, signer_caps) = fresh
        .after(&opened)
        .map_err(|e| signature_invalid(format!("the first revision: {e}")))?;
    if signer_caps & caps::MANAGE == 0 {
        return Err(Problem::new(
            StatusCode::FORBIDDEN,
            "grantDenied",
            "the first revision is not signed by an owner device",
        ));
    }
    // The device that signs the request is the device of the first grant.
    authorize(
        &state,
        &index,
        &headers,
        &method,
        &path_and_query(&uri),
        &body,
        caps::MANAGE,
    )
    .await?;

    let key = layout::new_record_key(&vault);
    let mut tx = state.db.begin().await?;
    crate::accounts::for_new_vault(&state, &mut tx, &account).await?;
    if state.oidc.owner_subject().is_none() && state.hosted.is_none() {
        // The first account that creates a vault owns the deployment.
        sqlx::query("SELECT pg_advisory_xact_lock(4242002)")
            .execute(&mut *tx)
            .await?;
        let taken: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM vaults WHERE account <> $1)")
                .bind(&account.key)
                .fetch_one(&mut *tx)
                .await?;
        if taken {
            return Err(Problem::new(
                StatusCode::FORBIDDEN,
                "accountDenied",
                "this deployment belongs to another account",
            ));
        }
    }
    sqlx::query(
        "INSERT INTO vaults (vault_id, account, create_operation, bootstrap, bootstrap_digest, shared) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(vault.0.as_slice())
    .bind(&account.key)
    .bind(operation.0.as_slice())
    .bind(&req.bootstrap)
    .bind(bootstrap_digest.0.as_slice())
    .bind(req.shared)
    .execute(&mut *tx)
    .await?;
    insert_accepted(
        &mut tx,
        vault,
        &opened,
        &req.first_revision,
        operation,
        Id::ZERO,
        &key,
    )
    .await?;
    accept(&state, slot, tx, index).await?;
    Ok((
        StatusCode::CREATED,
        Json(wire::CreatedVault {
            vault_id: vault.hex(),
            number: 1,
            state: "accepted".into(),
        }),
    ))
}

/// Commits an accepted revision and puts the index after it into the slot of
/// its vault. The work is a task of its own: when the client goes away, its
/// handler ends at once, but the lock of the vault is held until the
/// database answered, so nobody reads the authority from before the commit.
/// After an uncertain answer the slot is empty and the next request loads
/// the vault from the database.
async fn accept(
    state: &SharedState,
    mut slot: tokio::sync::OwnedMutexGuard<Option<VaultIndex>>,
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
    next: VaultIndex,
) -> Result<()> {
    let state = state.clone();
    tokio::spawn(async move {
        *slot = None;
        tx.commit().await?;
        *slot = Some(next);
        drop(slot);
        fault::point("after-accept");
        state.export_notify.notify_one();
        state.customer_notify.notify_waiters();
        Ok(())
    })
    .await
    .map_err(|e| Problem::internal(format!("the commit task: {e}")))?
}

async fn insert_accepted(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    vault: Id,
    opened: &drive_archive::model::OpenedRevision,
    bytes: &[u8],
    operation: Id,
    reservation: Id,
    key: &str,
) -> Result<()> {
    let number = opened.revision.number as i64;
    sqlx::query(
        "INSERT INTO revisions (vault_id, number, digest, bytes, operation_id, reservation_id, \
         record_key, signer_device, state) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'accepted')",
    )
    .bind(vault.0.as_slice())
    .bind(number)
    .bind(opened.digest.0.as_slice())
    .bind(bytes)
    .bind(operation.0.as_slice())
    .bind(reservation.0.as_slice())
    .bind(key)
    .bind(opened.revision.signer_device.0.as_slice())
    .execute(&mut **tx)
    .await?;
    sqlx::query("INSERT INTO export_jobs (vault_id, number) VALUES ($1, $2)")
        .bind(vault.0.as_slice())
        .bind(number)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

// -- Reads ------------------------------------------------------------------------

/// Authorizes a read request of a device that holds `need`.
pub(crate) async fn reader(
    state: &AppState,
    vault: Id,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
    need: u64,
) -> Result<VaultIndex> {
    let slot = state.vaults.slot(vault);
    let index = {
        let mut slot = slot.lock().await;
        index_of(state, &mut slot, vault).await?
    };
    authorize(
        state,
        &index,
        headers,
        method,
        &path_and_query(uri),
        body,
        need,
    )
    .await?;
    Ok(index)
}

/// Authorizes a read of the signed history, which a removed device may read
/// up to its own removal. It returns the number of that revision.
async fn history_reader(
    state: &AppState,
    vault: Id,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Option<u64>> {
    let slot = state.vaults.slot(vault);
    let index = {
        let mut slot = slot.lock().await;
        index_of(state, &mut slot, vault).await?
    };
    authorize_history(state, &index, headers, method, &path_and_query(uri), body).await
}

pub async fn get_head(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Head>> {
    let vault = parse_id(&vault)?;
    reader(&state, vault, &method, &uri, &headers, &[], caps::READ).await?;
    let rows = sqlx::query(
        "(SELECT number, digest, state FROM revisions WHERE vault_id = $1 AND state = 'visible' \
           ORDER BY number DESC LIMIT 1) \
         UNION ALL (SELECT number, digest, state FROM revisions \
           WHERE vault_id = $1 AND state <> 'visible' ORDER BY number)",
    )
    .bind(vault.0.as_slice())
    .fetch_all(&state.db)
    .await?;
    let mut head = wire::Head {
        visible: None,
        pending: Vec::new(),
    };
    for row in rows {
        let r = wire::RevisionRef {
            number: row.get::<i64, _>(0) as u64,
            digest: hex::encode(row.get::<Vec<u8>, _>(1)),
            state: row.get(2),
        };
        if r.state == "visible" {
            head.visible = Some(r);
        } else {
            head.pending.push(r);
        }
    }
    Ok(Json(head))
}

pub async fn get_revisions(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    Query(q): Query<wire::RevisionsQuery>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::RevisionsPage>> {
    let vault = parse_id(&vault)?;
    let revoked_at = history_reader(&state, vault, &method, &uri, &headers, &[]).await?;
    let until = revoked_at.map_or(i64::MAX, |n| n as i64);
    let from = q.from.unwrap_or(1).max(1);
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let rows = sqlx::query(
        "SELECT number, digest, record_key, state, bytes FROM revisions \
           WHERE vault_id = $1 AND number BETWEEN $2 AND $4 \
         UNION ALL SELECT number, digest, record_key, 'forked', bytes FROM fork_revisions \
           WHERE vault_id = $1 AND number BETWEEN $2 AND $4 ORDER BY 1, 4, 2 LIMIT $3",
    )
    .bind(vault.0.as_slice())
    .bind(i64::try_from(from).unwrap_or(i64::MAX))
    .bind(limit as i64 + 1)
    .bind(until)
    .fetch_all(&state.db)
    .await?;
    let mut revisions: Vec<wire::RevisionEntry> = rows
        .iter()
        .map(|row| wire::RevisionEntry {
            number: row.get::<i64, _>(0) as u64,
            digest: hex::encode(row.get::<Vec<u8>, _>(1)),
            key: row.get(2),
            state: row.get(3),
            bytes: row.get(4),
        })
        .collect();
    let next = if revisions.len() as u64 > limit {
        revisions.pop().map(|r| r.number)
    } else {
        None
    };
    let last = revisions.last().map_or(0, |r| r.number);
    let abandoned = sqlx::query(
        "SELECT number, digest, record_key, bytes FROM abandoned_revisions \
         WHERE vault_id = $1 AND by_number BETWEEN $2 AND $3 AND number <= $4 ORDER BY number",
    )
    .bind(vault.0.as_slice())
    .bind(i64::try_from(from).unwrap_or(i64::MAX))
    .bind(last as i64)
    .bind(until)
    .fetch_all(&state.db)
    .await?
    .iter()
    .map(|row| wire::RevisionEntry {
        number: row.get::<i64, _>(0) as u64,
        digest: hex::encode(row.get::<Vec<u8>, _>(1)),
        key: row.get(2),
        state: "abandoned".into(),
        bytes: row.get(3),
    })
    .collect();
    Ok(Json(wire::RevisionsPage {
        revisions,
        abandoned,
        next,
        revoked_at,
    }))
}

pub async fn get_records(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::Records>> {
    let vault = parse_id(&vault)?;
    let revoked_at = history_reader(&state, vault, &method, &uri, &headers, &body).await?;
    let req: wire::RecordsRequest = parse_json(&body)?;
    // A removed device verifies the revisions with the bootstrap alone.
    if revoked_at.is_some() && !req.manifests.is_empty() {
        return Err(no_grant());
    }
    if req.manifests.len() > 1000 {
        return Err(Problem::bad_request("at most 1000 records in one request"));
    }
    let mut out = wire::Records {
        bootstrap: None,
        manifests: Vec::new(),
    };
    if req.bootstrap {
        let row = sqlx::query("SELECT bootstrap, bootstrap_digest FROM vaults WHERE vault_id = $1")
            .bind(vault.0.as_slice())
            .fetch_one(&state.db)
            .await?;
        out.bootstrap = Some(wire::RecordEntry {
            digest: hex::encode(row.get::<Vec<u8>, _>(1)),
            key: layout::bootstrap_key(&vault),
            bytes: row.get(0),
        });
    }
    let digests = req
        .manifests
        .iter()
        .map(|d| Ok(digest_hex(d)?.0.to_vec()))
        .collect::<Result<Vec<_>>>()?;
    let rows = sqlx::query(
        "SELECT digest, record_key, bytes FROM manifests WHERE vault_id = $1 AND digest = ANY($2)",
    )
    .bind(vault.0.as_slice())
    .bind(&digests)
    .fetch_all(&state.db)
    .await?;
    let read = rows.into_iter().map(|row| {
        let state = &state;
        async move {
            let digest = Digest::from_slice(&row.get::<Vec<u8>, _>(0))
                .map_err(|e| Problem::internal(e.message))?;
            let key: String = row.get(1);
            let kept: Option<Vec<u8>> = row.get(2);
            let bytes = match kept.filter(|b| Digest::of(b) == digest) {
                Some(b) => b,
                None => keep_manifest(state, vault, &digest, &key).await?,
            };
            Ok::<_, Problem>(wire::RecordEntry {
                digest: digest.hex(),
                key,
                bytes,
            })
        }
    });
    out.manifests = futures::stream::iter(read)
        .buffer_unordered(16)
        .try_collect()
        .await?;
    Ok(Json(out))
}

/// The largest manifest that the database keeps a copy of. A larger one
/// belongs to a file of many gigabytes, and its one read does not matter.
pub(crate) const KEPT_BYTES: usize = 1 << 20;

/// The bytes of one manifest, from the database or from the storage.
pub(crate) async fn manifest_bytes(
    state: &AppState,
    vault: Id,
    digest: &Digest,
) -> Result<Vec<u8>> {
    let (key, kept): (String, Option<Vec<u8>>) = sqlx::query_as(
        "SELECT record_key, bytes FROM manifests WHERE vault_id = $1 AND digest = $2",
    )
    .bind(vault.0.as_slice())
    .bind(digest.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(Problem::not_found)?;
    match kept.filter(|b| Digest::of(b) == *digest) {
        Some(b) => Ok(b),
        None => keep_manifest(state, vault, digest, &key).await,
    }
}

/// Reads a manifest from the primary target and keeps a copy of it.
async fn keep_manifest(state: &AppState, vault: Id, digest: &Digest, key: &str) -> Result<Vec<u8>> {
    let bytes = state
        .primary()
        .read(key, 64 * 1024 * 1024)
        .await
        .map_err(|e| Problem::unavailable("targetUnavailable", e.to_string(), 5))?
        .ok_or_else(|| Problem::internal(format!("manifest {key} is missing in storage")))?;
    // Damaged bytes go out as before, for the client to refuse, but are
    // not kept.
    if bytes.len() <= KEPT_BYTES && Digest::of(&bytes) == *digest {
        sqlx::query("UPDATE manifests SET bytes = $3 WHERE vault_id = $1 AND digest = $2")
            .bind(vault.0.as_slice())
            .bind(digest.0.as_slice())
            .bind(&bytes[..])
            .execute(&state.db)
            .await?;
    }
    Ok(bytes.to_vec())
}

/// The most versions that one change may name.
const MAX_LISTED: usize = 100_000;

/// Which of `wanted`, values of a column of the manifests, have a manifest
/// with every object still there. The objects of an upload that was cleaned
/// up, or that a deletion plan takes, are not.
async fn stored(
    state: &AppState,
    vault: Id,
    column: &'static str,
    wanted: &[Vec<u8>],
) -> Result<HashSet<Vec<u8>>> {
    let rows: Vec<Vec<u8>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT m.{column} FROM manifests m WHERE m.vault_id = $1 AND m.{column} = ANY($2) \
         AND NOT EXISTS (SELECT 1 FROM receipts r WHERE r.session_id = m.session_id \
           AND r.deleted_at IS NOT NULL)"
    )))
    .bind(vault.0.as_slice())
    .bind(wanted)
    .fetch_all(&state.db)
    .await?;
    Ok(rows.into_iter().collect())
}

// -- reserve ------------------------------------------------------------------------

pub async fn reserve(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::Reserved>> {
    let vault = parse_id(&vault)?;
    let slot = state.vaults.slot(vault);
    let mut slot = slot.lock().await;
    let index = index_of(&state, &mut slot, vault).await?;
    let who = authorize(
        &state,
        &index,
        &headers,
        &method,
        &path_and_query(&uri),
        &body,
        caps::CONTRIBUTE,
    )
    .await?;
    let req: wire::Reserve = parse_json(&body)?;
    let operation = parse_id(&req.operation_id)?;
    let lifetime = state.limits.reservation_seconds;

    // A repeat of the same operation returns its reservation.
    if let Some(row) = sqlx::query(
        "SELECT reservation_id, state, greatest(0, extract(epoch FROM expires_at - now()))::bigint \
         FROM reservations WHERE vault_id = $1 AND operation_id = $2",
    )
    .bind(vault.0.as_slice())
    .bind(operation.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    {
        let st: String = row.get(1);
        let left: i64 = row.get(2);
        if st == "active" && left > 0 || st == "consumed" {
            return Ok(Json(wire::Reserved {
                reservation_id: hex::encode(row.get::<Vec<u8>, _>(0)),
                lifetime_seconds: left as u64,
            }));
        }
        return Err(Problem::conflict(
            "reservationExpired",
            "the reservation of this operation expired; reserve with a new operation",
        ));
    }

    // No later change passes a predecessor that is not yet visible.
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM revisions WHERE vault_id = $1 AND state <> 'visible'",
    )
    .bind(vault.0.as_slice())
    .fetch_one(&state.db)
    .await?;
    if pending > 0 {
        return Err(Problem::unavailable(
            "reservationBusy",
            "the previous revision is still being exported",
            1,
        ));
    }
    let predecessor = digest_hex(&req.predecessor_digest)?;
    // The owner goes on from the end of a branch, or from the head after the
    // first of several choices. The commit checks that it is a choice.
    let mut chosen = false;
    if let Some(problem) = on_hold(&state, vault).await? {
        let forked = problem.code == "historyForked";
        chosen = forked && Branches::read(&state, vault).await?.ends(&predecessor);
        if !forked || !chosen && predecessor != index.accepted_digest {
            return Err(problem);
        }
    }
    // An owner device goes on from an earlier revision when it gives up the
    // present head.
    let instead = match &req.abandoned {
        Some(a) if req.predecessor_number < index.accepted_number => {
            let held = index.device_keys(who.device, caps::MANAGE, crate::now());
            if held.is_empty() {
                return Err(Problem::new(
                    StatusCode::FORBIDDEN,
                    "grantDenied",
                    "only an owner device gives up a part of the history",
                ));
            }
            let known: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM revisions WHERE vault_id = $1 AND number = $2 AND digest = $3",
            )
            .bind(vault.0.as_slice())
            .bind(req.predecessor_number as i64)
            .bind(predecessor.0.as_slice())
            .fetch_one(&state.db)
            .await?;
            known == 1
                && a.number == index.accepted_number
                && digest_hex(&a.digest)? == index.accepted_digest
        }
        _ => false,
    };
    if !chosen
        && !instead
        && (req.predecessor_number != index.accepted_number || predecessor != index.accepted_digest)
    {
        return Err(Problem::conflict(
            "staleHead",
            "the predecessor is not the current head; read the history again",
        )
        .with(json!({"head": {"number": index.accepted_number, "digest": index.accepted_digest.hex()}})));
    }

    // Every referenced version must be fully stored.
    if req.versions.len() > MAX_LISTED {
        return Err(Problem::bad_request("too many versions in one reservation"));
    }
    let versions = req
        .versions
        .iter()
        .map(|v| Ok(parse_id(v)?.0.to_vec()))
        .collect::<Result<Vec<_>>>()?;
    let stored = stored(&state, vault, "version_id", &versions).await?;
    let missing: Vec<&String> = req
        .versions
        .iter()
        .zip(&versions)
        .filter(|(_, v)| !stored.contains(*v))
        .map(|(v, _)| v)
        .collect();
    if !missing.is_empty() {
        return Err(
            Problem::conflict("missingReceipts", "some versions are not fully stored")
                .with(json!({ "versions": missing })),
        );
    }

    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE reservations SET state = 'released' WHERE vault_id = $1 AND state = 'active' \
         AND expires_at <= now()",
    )
    .bind(vault.0.as_slice())
    .execute(&mut *tx)
    .await?;
    if let Some(left) = sqlx::query_scalar::<_, i64>(
        "SELECT greatest(1, ceil(extract(epoch FROM expires_at - now())))::bigint \
         FROM reservations WHERE vault_id = $1 AND state = 'active'",
    )
    .bind(vault.0.as_slice())
    .fetch_optional(&mut *tx)
    .await?
    {
        return Err(Problem::unavailable(
            "reservationBusy",
            "another writer holds the reservation of this vault",
            left as u64,
        ));
    }
    let reservation = Id::random();
    sqlx::query(
        "INSERT INTO reservations (reservation_id, vault_id, operation_id, device_id, \
         predecessor_number, predecessor_digest, versions, state, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'active', now() + make_interval(secs => $8))",
    )
    .bind(reservation.0.as_slice())
    .bind(vault.0.as_slice())
    .bind(operation.0.as_slice())
    .bind(who.device.0.as_slice())
    .bind(req.predecessor_number as i64)
    .bind(predecessor.0.as_slice())
    .bind(serde_json::to_value(&req.versions).unwrap_or_default())
    .bind(lifetime as f64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(wire::Reserved {
        reservation_id: reservation.hex(),
        lifetime_seconds: lifetime,
    }))
}

// -- forks ----------------------------------------------------------------------------

/// Why a vault takes no change now, when it does not.
async fn on_hold(state: &AppState, vault: Id) -> Result<Option<Problem>> {
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT kind, reason FROM vault_holds WHERE vault_id = $1")
            .bind(vault.0.as_slice())
            .fetch_optional(&state.db)
            .await?;
    Ok(row.map(|(kind, reason)| match kind.as_str() {
        "fork" => Problem::conflict("historyForked", reason),
        _ => Problem::conflict("historyIncomplete", reason),
    }))
}

/// One revision after the point where the history forks.
struct Forked {
    opened: drive_archive::model::OpenedRevision,
    bytes: Vec<u8>,
    key: String,
}

/// The branches between which the owner has to choose.
struct Branches(Vec<Forked>);

/// A continuation that chooses a branch.
struct Choice {
    /// The revisions of the branch that were not accepted yet, in order.
    path: Vec<Forked>,
    /// What waits for no other choice: that path and the abandoned branch.
    settled: Vec<Digest>,
    /// The revisions that nothing needs any more after the choice.
    given_up: Vec<Forked>,
    /// When the branch leaves the accepted history before its head: the
    /// number from which its revisions take the place of the accepted ones.
    instead: Option<u64>,
    /// Whether the choice gives up the head of the database.
    gives_up_head: bool,
}

impl Branches {
    async fn read(state: &AppState, vault: Id) -> Result<Self> {
        let rows = sqlx::query(
            "SELECT bytes, record_key FROM fork_revisions WHERE vault_id = $1 ORDER BY number",
        )
        .bind(vault.0.as_slice())
        .fetch_all(&state.db)
        .await?;
        rows.into_iter()
            .map(|r| {
                let bytes: Vec<u8> = r.get(0);
                let opened = Revision::open(&bytes).map_err(|e| Problem::internal(e.message))?;
                Ok(Forked {
                    opened,
                    bytes,
                    key: r.get(1),
                })
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    fn ends(&self, digest: &Digest) -> bool {
        self.0.iter().any(|r| r.opened.digest == *digest)
            && !self
                .0
                .iter()
                .any(|r| r.opened.revision.predecessor == *digest)
    }

    /// From `end` back to where the branches begin, in order, and the
    /// revision before that.
    fn path(&self, end: Digest) -> (Vec<Digest>, Digest) {
        let mut out = Vec::new();
        let mut at = end;
        while let Some(r) = self.0.iter().find(|r| r.opened.digest == at) {
            out.push(at);
            at = r.opened.revision.predecessor;
        }
        out.reverse();
        (out, at)
    }

    /// The choice that `new` makes: it goes on from the end of a branch, or
    /// from the head itself, and abandons another end.
    fn choose(
        mut self,
        index: &VaultIndex,
        new: &drive_archive::model::OpenedRevision,
    ) -> Option<Choice> {
        let from = new.revision.predecessor;
        let end = new.revision.continuation.as_ref()?.abandoned_digest;
        let gives_up_head = end == index.accepted_digest;
        if from != index.accepted_digest && !self.ends(&from)
            || !gives_up_head && !self.ends(&end)
            || from == end
        {
            return None;
        }
        let (kept, start) = self.path(from);
        let instead = (start != index.accepted_digest).then(|| {
            let first = self
                .0
                .iter()
                .find(|r| kept.first() == Some(&r.opened.digest));
            first.map_or(new.revision.number, |r| r.opened.revision.number)
        });
        // What goes on from the head has nothing to abandon there.
        if instead.is_none() && gives_up_head {
            return None;
        }
        // The abandoned branch, up to where another one leaves it.
        let mut settled = kept.clone();
        for d in self.path(end).0.into_iter().rev() {
            let needed = kept.contains(&d)
                || self.0.iter().any(|r| {
                    r.opened.revision.predecessor == d && !settled.contains(&r.opened.digest)
                });
            if needed {
                break;
            }
            settled.push(d);
        }
        let (mut path, mut given_up) = (Vec::new(), Vec::new());
        self.0.sort_by_key(|r| r.opened.revision.number);
        for r in self.0 {
            if kept.contains(&r.opened.digest) {
                path.push(r);
            } else if settled.contains(&r.opened.digest) {
                given_up.push(r);
            }
        }
        Some(Choice {
            path,
            settled,
            given_up,
            instead,
            gives_up_head,
        })
    }
}

// -- commit ---------------------------------------------------------------------------

pub async fn commit(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::CommitStatus>> {
    let vault = parse_id(&vault)?;
    let mut slot = state.vaults.slot(vault).lock_owned().await;
    let index = index_of(&state, &mut slot, vault).await?;
    let who = authorize(
        &state,
        &index,
        &headers,
        &method,
        &path_and_query(&uri),
        &body,
        caps::CONTRIBUTE,
    )
    .await?;
    let req: wire::Commit = parse_json(&body)?;
    let operation = parse_id(&req.operation_id)?;
    let reservation = parse_id(&req.reservation_id)?;

    // A repeat returns the result of the operation; other bytes with the
    // same operation are a conflict.
    if let Some(row) = sqlx::query(
        "SELECT number, digest, state FROM revisions WHERE vault_id = $1 AND operation_id = $2",
    )
    .bind(vault.0.as_slice())
    .bind(operation.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    {
        let digest: Vec<u8> = row.get(1);
        if digest != Digest::of(&req.revision).0 {
            return Err(Problem::conflict(
                "operationConflict",
                "this operation was committed with other bytes",
            ));
        }
        return Ok(Json(wire::CommitStatus {
            state: row.get(2),
            number: Some(row.get::<i64, _>(0) as u64),
        }));
    }

    let Some(row) = sqlx::query(
        "SELECT operation_id, device_id, predecessor_number, predecessor_digest, state, \
         expires_at > now() FROM reservations WHERE reservation_id = $1 AND vault_id = $2",
    )
    .bind(reservation.0.as_slice())
    .bind(vault.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    else {
        return Err(Problem::conflict(
            "reservationExpired",
            "the reservation is unknown or expired; reserve again",
        ));
    };
    let r_operation: Vec<u8> = row.get(0);
    let r_device: Vec<u8> = row.get(1);
    let r_number: i64 = row.get(2);
    let r_digest: Vec<u8> = row.get(3);
    let r_state: String = row.get(4);
    let live: bool = row.get(5);
    if r_state != "active" || !live {
        return Err(Problem::conflict(
            "reservationExpired",
            "the reservation expired; the signature is never exported, reserve again",
        ));
    }
    if r_operation != operation.0 || r_device != who.device.0 {
        return Err(binding_mismatch(
            "the reservation belongs to another operation or device",
        ));
    }

    let opened = Revision::open(&req.revision)
        .map_err(|e| signature_invalid(format!("the revision: {}", e.message)))?;
    let rev = &opened.revision;
    if rev.vault_id != vault
        || rev.reservation_id != reservation
        || !rev.operation_ids.contains(&operation)
        || rev.signer_device != who.device
        || rev.number != r_number as u64 + 1
        || rev.predecessor.0.as_slice() != r_digest.as_slice()
    {
        return Err(binding_mismatch(
            "the revision does not bind this vault, reservation, operation, device and predecessor",
        ));
    }
    // Other rules count from this time, such as the days in the trash.
    let skew = state.limits.signature_skew_seconds;
    if crate::now().abs_diff(rev.created_at) > skew {
        return Err(binding_mismatch(
            "the time of the revision is not the present one; check the clock of this device",
        ));
    }
    if rev.manifest_digests.len() > MAX_LISTED {
        return Err(Problem::bad_request("too many manifests in one revision"));
    }
    // While a fork waits, only the choice of the owner is taken. It brings
    // the revisions of its branch with it.
    let choice = match on_hold(&state, vault).await? {
        None => None,
        Some(p) if p.code != "historyForked" => return Err(p),
        Some(p) => match Branches::read(&state, vault).await?.choose(&index, &opened) {
            Some(c) => Some(c),
            None => return Err(p),
        },
    };
    let mut named = crate::export::digest_list(&rev.manifest_digests);
    for r in choice.iter().flat_map(|c| &c.path) {
        named.extend(crate::export::digest_list(
            &r.opened.revision.manifest_digests,
        ));
    }
    // A suspended account changes everything but brings no new file.
    let brings: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM unnest($2::bytea[]) d WHERE NOT EXISTS (SELECT 1 \
           FROM manifests m WHERE m.vault_id = $1 AND m.digest = d AND m.visible))",
    )
    .bind(vault.0.as_slice())
    .bind(&named)
    .fetch_one(&state.db)
    .await?;
    if brings {
        crate::accounts::may_store(&state, vault, &headers).await?;
    }
    let stored = stored(&state, vault, "digest", &named).await?;
    let missing: Vec<String> = named
        .iter()
        .filter(|d| !stored.contains(*d))
        .map(hex::encode)
        .collect();
    if !missing.is_empty() {
        return Err(Problem::conflict(
            "missingReceipts",
            "some files of this change are not stored any more; upload them again",
        )
        .with(json!({ "manifests": missing })));
    }
    // A new version belongs to the keys of its revision. The client makes
    // the manifest again when a removal came in between.
    let stale: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM manifests WHERE vault_id = $1 AND digest = ANY($2) \
         AND NOT visible AND access_epoch <> $3",
    )
    .bind(vault.0.as_slice())
    .bind(crate::export::digest_list(&rev.manifest_digests))
    .bind(rev.access_epoch as i64)
    .fetch_one(&state.db)
    .await?;
    if stale > 0 {
        return Err(Problem::conflict(
            "staleKeys",
            "a file of this change is wrapped for earlier keys of the vault",
        ));
    }
    let denied = |e: String| {
        Problem::new(
            StatusCode::FORBIDDEN,
            "grantDenied",
            format!("the revision: {e}"),
        )
    };
    if choice.is_some()
        && !crate::restored::counts(&state, vault, &opened)
            .await
            .map_err(Problem::internal)?
    {
        return Err(denied(
            "its signer is no owner device on the branch that it gives up".into(),
        ));
    }
    let instead = choice.is_none() && rev.number <= index.accepted_number;
    let mut before = index;
    if let Some(from) = choice.as_ref().and_then(|c| c.instead) {
        // A removed device cannot undo its removal: its signer is also an
        // owner device at the head that the vault leaves.
        let owners = before.device_keys(rev.signer_device, caps::MANAGE, rev.created_at);
        if !owners.contains(&opened.signer_key) {
            return Err(denied(
                "the signer is no owner device at the present head".into(),
            ));
        }
        before = VaultIndex::load_until(&state.db, vault, from - 1)
            .await?
            .ok_or_else(Problem::not_found)?;
    }
    for r in choice.iter().flat_map(|c| &c.path) {
        before = before.after(&r.opened).map_err(Problem::internal)?.0;
    }
    let (next, signer_caps) = if instead {
        let next = before.instead(&state.db, &opened).await?;
        (next.map_err(denied)?, caps::ALL)
    } else {
        before.after(&opened).map_err(denied)?
    };
    if signer_caps & caps::CONTRIBUTE == 0 {
        return Err(Problem::new(
            StatusCode::FORBIDDEN,
            "grantDenied",
            "the signer holds no contribute grant",
        ));
    }
    if who.member.is_some() {
        crate::members::check_manager(&state, &next, rev).await?;
    }

    let key = layout::new_record_key(&vault);
    let mut tx = state.db.begin().await?;
    let consumed = sqlx::query(
        "UPDATE reservations SET state = 'consumed' WHERE reservation_id = $1 AND state = 'active' \
         AND expires_at > now()",
    )
    .bind(reservation.0.as_slice())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if consumed != 1 {
        return Err(Problem::conflict(
            "reservationExpired",
            "the reservation expired during the commit; reserve again",
        ));
    }
    if let Some(c) = &choice {
        if let Some(from) = c.instead {
            let taken: Vec<Vec<u8>> = sqlx::query_scalar(
                "SELECT digest FROM revisions WHERE vault_id = $1 AND number >= $2",
            )
            .bind(vault.0.as_slice())
            .bind(from as i64)
            .fetch_all(&mut *tx)
            .await?;
            give_up(&mut tx, vault, from).await?;
            // The former head is a branch like the others until a choice
            // gives it up.
            if !c.gives_up_head {
                for d in &taken {
                    let d = Digest::from_slice(d).map_err(|e| Problem::internal(e.message))?;
                    crate::restored::again_forked(&mut tx, vault, &d)
                        .await
                        .map_err(Problem::internal)?;
                }
                sqlx::query(
                    "DELETE FROM abandoned_revisions WHERE vault_id = $1 AND digest = ANY($2)",
                )
                .bind(vault.0.as_slice())
                .bind(&taken)
                .execute(&mut *tx)
                .await?;
            }
        }
        for r in &c.path {
            crate::restored::accept(&mut tx, vault, &r.opened, &r.bytes, &r.key)
                .await
                .map_err(Problem::internal)?;
        }
        for r in &c.given_up {
            crate::restored::keep_abandoned(
                &mut tx, vault, rev.number, &r.opened, &r.bytes, &r.key,
            )
            .await
            .map_err(Problem::internal)?;
        }
        sqlx::query("DELETE FROM fork_revisions WHERE vault_id = $1 AND digest = ANY($2)")
            .bind(vault.0.as_slice())
            .bind(crate::export::digest_list(&c.settled))
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM vault_holds WHERE vault_id = $1 \
             AND NOT EXISTS (SELECT 1 FROM fork_revisions WHERE vault_id = $1)",
        )
        .bind(vault.0.as_slice())
        .execute(&mut *tx)
        .await?;
    }
    if instead {
        give_up(&mut tx, vault, rev.number).await?;
    }
    insert_accepted(
        &mut tx,
        vault,
        &opened,
        &req.revision,
        operation,
        reservation,
        &key,
    )
    .await?;
    next.fence_removed(&mut tx).await?;
    accept(&state, slot, tx, next).await?;
    Ok(Json(wire::CommitStatus {
        state: settled(&state, vault, rev.number).await?,
        number: Some(rev.number),
    }))
}

/// The state of an accepted revision once it is visible, or after a second.
async fn settled(state: &AppState, vault: Id, number: u64) -> Result<String> {
    let end = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
    loop {
        // Listening starts before the look, so that no notice is missed.
        let notice = state.visible_notify.notified();
        tokio::pin!(notice);
        notice.as_mut().enable();
        let now: String =
            sqlx::query_scalar("SELECT state FROM revisions WHERE vault_id = $1 AND number = $2")
                .bind(vault.0.as_slice())
                .bind(number as i64)
                .fetch_one(&state.db)
                .await?;
        if now == "visible" || tokio::time::timeout_at(end, notice).await.is_err() {
            return Ok(now);
        }
    }
}

pub async fn commit_status(
    State(state): State<SharedState>,
    Path((vault, operation)): Path<(String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::CommitStatus>> {
    let vault = parse_id(&vault)?;
    let operation = parse_id(&operation)?;
    reader(&state, vault, &method, &uri, &headers, &[], caps::READ).await?;
    let row = sqlx::query(
        "SELECT number, state FROM revisions WHERE vault_id = $1 AND operation_id = $2",
    )
    .bind(vault.0.as_slice())
    .bind(operation.0.as_slice())
    .fetch_optional(&state.db)
    .await?;
    Ok(Json(match row {
        Some(row) => wire::CommitStatus {
            state: row.get(1),
            number: Some(row.get::<i64, _>(0) as u64),
        },
        None => wire::CommitStatus {
            state: "unknown".into(),
            number: None,
        },
    }))
}
