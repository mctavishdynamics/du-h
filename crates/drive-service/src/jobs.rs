//! The job protocol: opaque processing jobs between devices, and the
//! publication of media sidecars. The service sees job identifiers, keys,
//! state and lease holders, never the kind, recipe or input. It refuses a
//! result whose lease epoch is stale, whose job is done, or whose device no
//! longer holds derive, and it never serves a sidecar of a device that has
//! lost derive, such as a revoked worker. Clients check every binding again
//! before they show a derivative.

use axum::body::Bytes as BodyBytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use drive_archive::model::{caps, Sidecar};
use drive_archive::{layout, Digest, Id};
use drive_protocol as wire;
use drive_protocol::job::JobDetails;
use futures::StreamExt;
use sqlx::Row;
use std::collections::HashMap;

use crate::problem::{Problem, Result};
use crate::storage::verify_read_back;
use crate::vaults::{authorize, index_of, Authorized, VaultIndex};
use crate::{parse_id, path_and_query, AppState, SharedState};

/// Attempts before a job is marked failed.
pub const MAX_ATTEMPTS: i32 = 3;
/// The sidecars of one request.
const MAX_SIDECARS: usize = 64;
/// The sidecars of one answer, in bytes before they are encoded as text.
const SIDECAR_ANSWER: u64 = 48 << 20;

fn unprocessable(code: &'static str, message: impl Into<String>) -> Problem {
    Problem::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

pub(crate) async fn vault_auth(
    state: &AppState,
    vault: Id,
    headers: &HeaderMap,
    method: &Method,
    uri: &axum::http::Uri,
    body: &[u8],
    need: u64,
) -> Result<(VaultIndex, Authorized)> {
    let index = {
        let slot = state.vaults.slot(vault);
        let mut slot = slot.lock().await;
        index_of(state, &mut slot, vault).await?
    };
    let who = authorize(
        state,
        &index,
        headers,
        method,
        &path_and_query(uri),
        body,
        need,
    )
    .await?;
    Ok((index, who))
}

fn info(r: &sqlx::postgres::PgRow) -> wire::JobInfo {
    wire::JobInfo {
        job_id: hex::encode(r.get::<Vec<u8>, _>("job_id")),
        job_key: hex::encode(r.get::<Vec<u8>, _>("job_key")),
        state: r.get("state"),
        creator: hex::encode(r.get::<Vec<u8>, _>("creator_device")),
        details: r.get("details"),
        signature: r.get("signature"),
        attempts: r.get::<i32, _>("attempts") as u32,
    }
}

const COLUMNS: &str = "job_id, job_key, state, creator_device, details, signature, attempts";

pub async fn create_job(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<(StatusCode, Json<wire::JobInfo>)> {
    let vault = parse_id(&vault)?;
    let (index, who) = vault_auth(
        &state,
        vault,
        &headers,
        &method,
        &uri,
        &body,
        caps::CONTRIBUTE,
    )
    .await?;
    crate::accounts::may_store(&state, index.vault, &headers).await?;
    let req: wire::CreateJob = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    let details = JobDetails::decode(&req.details)
        .map_err(|e| Problem::bad_request(format!("the job details: {}", e.message)))?;
    if details.vault_id != vault
        || details.creator != who.device
        || details.job_key.hex() != req.job_key
    {
        return Err(unprocessable(
            "bindingMismatch",
            "the details name another vault, creator or job key",
        ));
    }
    let keys = index.device_keys(who.device, caps::CONTRIBUTE, crate::now());
    if !keys
        .iter()
        .any(|k| JobDetails::verify(&req.details, &req.signature, k).is_ok())
    {
        return Err(unprocessable(
            "signatureInvalid",
            "the job details are not signed by the creating device",
        ));
    }
    // Work that failed for good gets another chance when somebody asks for it
    // again later: the disk has room then, or the decoder was repaired.
    sqlx::query(
        "INSERT INTO jobs (job_id, vault_id, job_key, creator_device, details, signature) \
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (vault_id, job_key) DO UPDATE SET \
           creator_device = excluded.creator_device, details = excluded.details, \
           signature = excluded.signature, state = 'open', attempts = 0, last_reason = NULL, \
           finished_at = NULL \
         WHERE jobs.state = 'failed' AND jobs.details <> excluded.details \
           AND coalesce(jobs.finished_at, jobs.created_at) < now() - interval '1 hour'",
    )
    .bind(Id::random().0.as_slice())
    .bind(vault.0.as_slice())
    .bind(details.job_key.0.as_slice())
    .bind(who.device.0.as_slice())
    .bind(&req.details)
    .bind(&req.signature)
    .execute(&state.db)
    .await?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM jobs WHERE vault_id = $1 AND job_key = $2"
    )))
    .bind(vault.0.as_slice())
    .bind(details.job_key.0.as_slice())
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::OK, Json(info(&row))))
}

/// True when a finished job has no sidecar whose signer still holds
/// derive, as after the revocation of the worker that made them: the job
/// is offered again.
async fn orphaned(state: &AppState, index: &VaultIndex, job: &[u8]) -> Result<bool> {
    let rows = sqlx::query("SELECT signer_device, signer_key FROM sidecars WHERE job_id = $1")
        .bind(job)
        .fetch_all(&state.db)
        .await?;
    let now = crate::now();
    for r in rows {
        let device =
            Id::from_slice(&r.get::<Vec<u8>, _>(0)).map_err(|e| Problem::internal(e.message))?;
        let key: Vec<u8> = r.get(1);
        if index
            .device_keys(device, caps::DERIVE, now)
            .iter()
            .any(|k| k.as_slice() == key.as_slice())
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The signers of derivatives in a vault that still hold derive, each as
/// its device and key together.
async fn valid_signers(state: &AppState, vault: Id, index: &VaultIndex) -> Result<Vec<Vec<u8>>> {
    let rows = sqlx::query(
        "SELECT DISTINCT signer_device, signer_key FROM sidecars \
         WHERE vault_id = $1 AND job_id IS NOT NULL",
    )
    .bind(vault.0.as_slice())
    .fetch_all(&state.db)
    .await?;
    let now = crate::now();
    let mut valid = Vec::new();
    for r in rows {
        let (device, key): (Vec<u8>, Vec<u8>) = (r.get(0), r.get(1));
        let id = Id::from_slice(&device).map_err(|e| Problem::internal(e.message))?;
        if index
            .device_keys(id, caps::DERIVE, now)
            .iter()
            .any(|k| k.as_slice() == key.as_slice())
        {
            valid.push([device, key].concat());
        }
    }
    Ok(valid)
}

/// Marks the jobs failed whose last attempt ended without a word: the worker
/// was killed, perhaps by the job itself.
async fn give_up(state: &AppState, vault: Id) -> Result<()> {
    sqlx::query(
        "UPDATE jobs SET state = 'failed', attempts = attempts + 1, last_reason = NULL, \
         lease_until = NULL, finished_at = now() \
         WHERE vault_id = $1 AND state = 'leased' AND lease_until < now() AND attempts + 1 >= $2",
    )
    .bind(vault.0.as_slice())
    .bind(MAX_ATTEMPTS)
    .execute(&state.db)
    .await?;
    Ok(())
}

/// The jobs that wait for a device. A finished job is offered again when no
/// signer of its result holds derive any more, as after the revocation of
/// the worker that made it.
pub async fn list_offers(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    Query(q): Query<wire::OffersQuery>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Jobs>> {
    let vault = parse_id(&vault)?;
    let (index, _) = vault_auth(&state, vault, &headers, &method, &uri, &[], caps::DERIVE).await?;
    let after = q.after.as_deref().map(parse_id).transpose()?;
    let valid = valid_signers(&state, vault, &index).await?;
    give_up(&state, vault).await?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM jobs WHERE vault_id = $1 AND (state = 'open' \
         OR (state = 'leased' AND lease_until < now()) \
         OR (state = 'done' AND NOT EXISTS (SELECT 1 FROM sidecars s \
             WHERE s.job_id = jobs.job_id AND s.signer_device || s.signer_key = ANY($2)))) \
         AND ($3::bytea IS NULL OR (created_at, job_id) > \
             (SELECT a.created_at, a.job_id FROM jobs a WHERE a.job_id = $3)) \
         ORDER BY created_at, job_id LIMIT 50"
    )))
    .bind(vault.0.as_slice())
    .bind(valid)
    .bind(after.map(|a| a.0.to_vec()))
    .fetch_all(&state.db)
    .await?;
    let mut jobs: Vec<_> = rows.iter().map(info).collect();
    for j in &mut jobs {
        if j.state == "done" {
            j.state = "open".into();
        }
    }
    Ok(Json(wire::Jobs { jobs }))
}

/// The vault and key of a job, for the job routes.
async fn job_vault(state: &AppState, job: Id) -> Result<(Id, Digest)> {
    let row = sqlx::query("SELECT vault_id, job_key FROM jobs WHERE job_id = $1")
        .bind(job.0.as_slice())
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok((
        Id::from_slice(&row.get::<Vec<u8>, _>(0)).map_err(|e| Problem::internal(e.message))?,
        Digest::from_slice(&row.get::<Vec<u8>, _>(1)).map_err(|e| Problem::internal(e.message))?,
    ))
}

pub async fn claim_lease(
    State(state): State<SharedState>,
    Path(job): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<Json<wire::Lease>> {
    let job = parse_id(&job)?;
    let (vault, _) = job_vault(&state, job).await?;
    let (index, who) =
        vault_auth(&state, vault, &headers, &method, &uri, &body, caps::DERIVE).await?;
    crate::accounts::may_store(&state, index.vault, &headers).await?;
    let reopen = orphaned(&state, &index, &job.0).await?;
    give_up(&state, vault).await?;
    // A lease that ran out was an attempt; one for work that was done once
    // starts to count again.
    let row = sqlx::query(
        "UPDATE jobs SET state = 'leased', lease_epoch = lease_epoch + 1, lease_holder = $2, \
         attempts = CASE state WHEN 'leased' THEN attempts + 1 WHEN 'done' THEN 0 \
           ELSE attempts END, \
         lease_until = now() + make_interval(secs => $3) \
         WHERE job_id = $1 AND (state = 'open' OR (state = 'leased' AND lease_until < now()) \
           OR (state = 'done' AND $4)) \
         RETURNING lease_epoch, extract(epoch from lease_until)::bigint",
    )
    .bind(job.0.as_slice())
    .bind(who.device.0.as_slice())
    .bind(state.limits.job_lease_seconds as f64)
    .bind(reopen)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| {
        Problem::conflict(
            "leaseTaken",
            "another device holds the lease, or the job is finished",
        )
    })?;
    Ok(Json(wire::Lease {
        job_id: job.hex(),
        epoch: row.get::<i64, _>(0) as u64,
        expires_at: row.get::<i64, _>(1) as u64,
    }))
}

pub async fn renew_lease(
    State(state): State<SharedState>,
    Path(job): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<Json<wire::Lease>> {
    let job = parse_id(&job)?;
    let (vault, _) = job_vault(&state, job).await?;
    let (_, who) = vault_auth(&state, vault, &headers, &method, &uri, &body, caps::DERIVE).await?;
    let req: wire::LeaseRef = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    let row = sqlx::query(
        "UPDATE jobs SET lease_until = now() + make_interval(secs => $4) \
         WHERE job_id = $1 AND state = 'leased' AND lease_epoch = $2 AND lease_holder = $3 \
         AND lease_until >= now() RETURNING extract(epoch from lease_until)::bigint",
    )
    .bind(job.0.as_slice())
    .bind(req.epoch as i64)
    .bind(who.device.0.as_slice())
    .bind(state.limits.job_lease_seconds as f64)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| {
        Problem::conflict("leaseLost", "the lease expired or another device holds it")
    })?;
    Ok(Json(wire::Lease {
        job_id: job.hex(),
        epoch: req.epoch,
        expires_at: row.get::<i64, _>(0) as u64,
    }))
}

/// Checks and stores one sidecar of `who`; returns its digest.
async fn store_sidecar(
    state: &SharedState,
    index: &VaultIndex,
    who: &Authorized,
    vault: Id,
    record: &[u8],
    job: Option<(Id, Digest)>,
) -> Result<Digest> {
    let opened = Sidecar::open(record)
        .map_err(|e| unprocessable("signatureInvalid", format!("a sidecar: {}", e.message)))?;
    let s = &opened.sidecar;
    if s.vault_id != vault || s.signer_device != who.device {
        return Err(unprocessable(
            "bindingMismatch",
            "a sidecar names another vault or signer",
        ));
    }
    // The preview of a pending upload has a place of its own.
    if s.provisional {
        return Err(unprocessable(
            "bindingMismatch",
            "a provisional sidecar is for no stored version",
        ));
    }
    if let Some((_, key)) = job {
        if s.job_key != key {
            return Err(unprocessable(
                "bindingMismatch",
                "a sidecar names another job",
            ));
        }
    }
    if !index
        .device_keys(who.device, caps::DERIVE | caps::READ, crate::now())
        .contains(&opened.signer_key)
    {
        return Err(Problem::new(
            StatusCode::FORBIDDEN,
            "grantDenied",
            "the signer of the sidecar holds no derive grant",
        ));
    }
    // The source version must be stored: a sidecar never names data the
    // service does not hold.
    let known: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM manifests WHERE vault_id = $1 AND version_id = $2 AND digest = $3",
    )
    .bind(vault.0.as_slice())
    .bind(s.source_version.0.as_slice())
    .bind(s.source_manifest.0.as_slice())
    .fetch_one(&state.db)
    .await?;
    if known == 0 {
        return Err(unprocessable(
            "bindingMismatch",
            "a sidecar names a version that is not stored",
        ));
    }
    let digest = opened.digest;
    // A repeat after a lost answer stores nothing.
    let known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sidecars WHERE vault_id = $1 AND digest = $2)",
    )
    .bind(vault.0.as_slice())
    .bind(digest.0.as_slice())
    .fetch_one(&state.db)
    .await?;
    if known {
        return Ok(digest);
    }
    let usage = {
        let mut db = state.db.acquire().await?;
        crate::transfer::usage_of(state, &mut db, vault).await?
    };
    if usage.used_bytes + usage.reserved_bytes + record.len() as u64 > usage.quota_bytes {
        return Err(Problem::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "quotaExceeded",
            "the preview does not fit in the quota of this vault",
        )
        .with(serde_json::to_value(usage).unwrap_or_default()));
    }
    crate::quotas::preview_fits(state, 0, record.len() as u64).await?;
    // It goes on when the client goes away in the middle: a record that is
    // written and not noted would stay for good, also after a purge.
    let (state, device) = (state.clone(), who.device);
    let (record, job) = (Bytes::copy_from_slice(record), job.map(|(j, _)| j));
    tokio::spawn(async move { keep_sidecar(&state, device, vault, &opened, record, job).await })
        .await
        .map_err(|e| Problem::internal(format!("the task of a sidecar: {e}")))??;
    Ok(digest)
}

/// Writes a checked sidecar and notes it.
async fn keep_sidecar(
    state: &AppState,
    device: Id,
    vault: Id,
    opened: &drive_archive::model::OpenedSidecar,
    record: Bytes,
    job: Option<Id>,
) -> Result<()> {
    let (s, digest) = (&opened.sidecar, opened.digest);
    let length = record.len() as u64;
    let key = layout::new_sidecar_key(&vault, &s.source_version);
    let target = state.primary();
    target
        .write_new(&key, record)
        .await
        .map_err(|e| Problem::unavailable("targetUnavailable", e.to_string(), 5))?;
    if !verify_read_back(target.as_ref(), &key, length, &digest)
        .await
        .map_err(|e| Problem::unavailable("targetUnavailable", e.to_string(), 5))?
    {
        return Err(Problem::unavailable(
            "targetUnavailable",
            "a sidecar did not read back as sent",
            5,
        ));
    }
    let kept = sqlx::query(
        "INSERT INTO sidecars (vault_id, digest, job_id, source_version, record_key, signer_device, signer_key, role, length) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) ON CONFLICT DO NOTHING",
    )
    .bind(vault.0.as_slice())
    .bind(digest.0.as_slice())
    .bind(job.map(|j| j.0.to_vec()))
    .bind(s.source_version.0.as_slice())
    .bind(&key)
    .bind(device.0.as_slice())
    .bind(opened.signer_key.as_slice())
    .bind(&s.role)
    .bind(length as i64)
    .execute(&state.db)
    .await?
    .rows_affected();
    if kept == 1 {
        crate::replicate::record(state, target.target_id(), vault, &key, length, &digest)
            .await
            .map_err(Problem::internal)?;
    } else {
        // The same request at the same time was faster.
        if let Err(e) = target.delete_exact_replica(&key, None).await {
            tracing::warn!("a second copy of a preview stays at {key}: {e}");
        }
    }
    Ok(())
}

pub async fn submit_result(
    State(state): State<SharedState>,
    Path(job): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<Json<wire::JobInfo>> {
    let job = parse_id(&job)?;
    let (vault, job_key) = job_vault(&state, job).await?;
    let (index, who) =
        vault_auth(&state, vault, &headers, &method, &uri, &body, caps::DERIVE).await?;
    crate::accounts::may_store(&state, index.vault, &headers).await?;
    let req: wire::SubmitResult = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    // The first valid result wins: a stale lease or a finished job is
    // refused before anything is stored.
    let current: Option<i64> = sqlx::query_scalar(
        "SELECT lease_epoch FROM jobs WHERE job_id = $1 AND state = 'leased' \
         AND lease_holder = $2 AND lease_until >= now()",
    )
    .bind(job.0.as_slice())
    .bind(who.device.0.as_slice())
    .fetch_optional(&state.db)
    .await?;
    if current != Some(req.epoch as i64) {
        return Err(Problem::conflict(
            "stale",
            "the lease is stale or the job is finished; the result is discarded",
        ));
    }
    if req.sidecars.is_empty() || req.sidecars.len() > MAX_SIDECARS {
        return Err(Problem::bad_request("a result has 1 to 64 sidecars"));
    }
    for s in &req.sidecars {
        store_sidecar(&state, &index, &who, vault, &s.record, Some((job, job_key))).await?;
    }
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE jobs SET state = 'done', finished_at = now(), lease_until = NULL \
         WHERE job_id = $1 AND lease_epoch = $2 AND state = 'leased' RETURNING {COLUMNS}"
    )))
    .bind(job.0.as_slice())
    .bind(req.epoch as i64)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| Problem::conflict("stale", "another result won"))?;
    // The pieces of earlier attempts that stopped halfway have no index.
    // The result stands without this; the pieces also go with a purge.
    if let Err(e) = sweep_pieces(&state, vault, &req).await {
        tracing::warn!(vault = %vault, "pieces of stopped work stay: {}", e.message);
    }
    Ok(Json(info(&row)))
}

async fn sweep_pieces(state: &AppState, vault: Id, req: &wire::SubmitResult) -> Result<()> {
    let keep = req
        .pieces
        .iter()
        .filter_map(|p| hex::decode(p).ok())
        .collect::<Vec<_>>();
    for s in &req.sidecars {
        let Ok(o) = Sidecar::open(&s.record) else {
            continue;
        };
        // Each copy of a video has pieces of its own.
        if !["proxy", "proxy-low"].contains(&o.sidecar.role.as_str()) {
            continue;
        }
        let piece = format!("{}-piece", o.sidecar.role);
        let rows = sqlx::query(
            "SELECT digest, record_key FROM sidecars WHERE vault_id = $1 \
             AND source_version = $2 AND role = $3 AND digest <> ALL($4)",
        )
        .bind(vault.0.as_slice())
        .bind(o.sidecar.source_version.0.as_slice())
        .bind(piece)
        .bind(&keep)
        .fetch_all(&state.db)
        .await?;
        delete_sidecars(state, vault, &rows).await?;
    }
    Ok(())
}

pub async fn fail_job(
    State(state): State<SharedState>,
    Path(job): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<Json<wire::JobInfo>> {
    let job = parse_id(&job)?;
    let (vault, _) = job_vault(&state, job).await?;
    let (_, who) = vault_auth(&state, vault, &headers, &method, &uri, &body, caps::DERIVE).await?;
    let req: wire::FailJob = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE jobs SET attempts = attempts + 1, last_reason = $4, lease_until = NULL, \
         state = CASE WHEN attempts + 1 >= $5 THEN 'failed' ELSE 'open' END, \
         finished_at = CASE WHEN attempts + 1 >= $5 THEN now() END \
         WHERE job_id = $1 AND lease_epoch = $2 AND lease_holder = $3 AND state = 'leased' \
         RETURNING {COLUMNS}"
    )))
    .bind(job.0.as_slice())
    .bind(req.epoch as i64)
    .bind(who.device.0.as_slice())
    .bind(&req.reason)
    .bind(MAX_ATTEMPTS)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| Problem::conflict("leaseLost", "the lease is stale"))?;
    Ok(Json(info(&row)))
}

/// Gives a lease back before the work is done, as when an owner pauses the
/// worker. The try does not count, and the job is offered again.
pub async fn release_lease(
    State(state): State<SharedState>,
    Path(job): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<Json<wire::JobInfo>> {
    let job = parse_id(&job)?;
    let (vault, _) = job_vault(&state, job).await?;
    let (_, who) = vault_auth(&state, vault, &headers, &method, &uri, &body, caps::DERIVE).await?;
    let req: wire::LeaseRef = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE jobs SET state = 'open', lease_until = NULL \
         WHERE job_id = $1 AND lease_epoch = $2 AND lease_holder = $3 AND state = 'leased' \
         RETURNING {COLUMNS}"
    )))
    .bind(job.0.as_slice())
    .bind(req.epoch as i64)
    .bind(who.device.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| Problem::conflict("leaseLost", "the lease is stale"))?;
    Ok(Json(info(&row)))
}

/// The uploading client's own derivatives, outside a job.
pub async fn publish_sidecars(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<(StatusCode, Json<wire::Sidecars>)> {
    let vault = parse_id(&vault)?;
    let (index, who) =
        vault_auth(&state, vault, &headers, &method, &uri, &body, caps::DERIVE).await?;
    crate::accounts::may_store(&state, index.vault, &headers).await?;
    let req: wire::PublishSidecars = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    if req.sidecars.is_empty() || req.sidecars.len() > MAX_SIDECARS {
        return Err(Problem::bad_request("publish 1 to 64 sidecars at once"));
    }
    for s in &req.sidecars {
        store_sidecar(&state, &index, &who, vault, &s.record, None).await?;
    }
    Ok((
        StatusCode::CREATED,
        Json(wire::Sidecars {
            sidecars: req.sidecars,
        }),
    ))
}

/// The roles of the pieces of the copies of a video, which are many and large.
const PIECES: &[&str] = &["proxy-piece", "proxy-low-piece"];

/// One sidecar by its digest, as the stored bytes.
pub async fn get_sidecar(
    State(state): State<SharedState>,
    Path((vault, digest)): Path<(String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Response> {
    let vault = parse_id(&vault)?;
    let (index, _) = vault_auth(&state, vault, &headers, &method, &uri, &[], caps::READ).await?;
    let digest = hex::decode(&digest)
        .ok()
        .and_then(|d| Digest::from_slice(&d).ok())
        .ok_or_else(|| Problem::bad_request("the digest"))?;
    let row = sqlx::query(
        "SELECT record_key, signer_device, signer_key FROM sidecars \
         WHERE vault_id = $1 AND digest = $2",
    )
    .bind(vault.0.as_slice())
    .bind(digest.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(Problem::not_found)?;
    let device =
        Id::from_slice(&row.get::<Vec<u8>, _>(1)).map_err(|e| Problem::internal(e.message))?;
    let key: Vec<u8> = row.get(2);
    // A revoked worker's derivatives are never served.
    if !index
        .device_keys(device, caps::DERIVE, crate::now())
        .iter()
        .any(|k| k.as_slice() == key.as_slice())
    {
        return Err(Problem::not_found());
    }
    let record_key: String = row.get(0);
    let bytes = crate::transfer::read_whole(&state, &record_key, &digest)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}

/// Deletes sidecars, given as rows of digest and record key.
async fn delete_sidecars(
    state: &AppState,
    vault: Id,
    rows: &[sqlx::postgres::PgRow],
) -> Result<()> {
    for r in rows {
        // The copies first: a stop in between is repeated by the next call.
        for target in &state.targets {
            crate::replicate::forget(state, target.as_ref(), &r.get::<String, _>(1))
                .await
                .map_err(|e| Problem::unavailable("targetUnavailable", e, 5))?;
        }
        sqlx::query("DELETE FROM sidecars WHERE vault_id = $1 AND digest = $2")
            .bind(vault.0.as_slice())
            .bind(r.get::<Vec<u8>, _>(0))
            .execute(&state.db)
            .await?;
    }
    Ok(())
}

/// Deletes the derivatives of versions that an owner device purged. They
/// can always be made again from a version that still exists.
pub async fn drop_derivatives(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<Json<wire::DerivativesDropped>> {
    let vault = parse_id(&vault)?;
    vault_auth(&state, vault, &headers, &method, &uri, &body, caps::MANAGE).await?;
    let req: wire::DropDerivatives = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    let versions = req
        .versions
        .iter()
        .map(|v| Ok(parse_id(v)?.0.to_vec()))
        .collect::<Result<Vec<_>>>()?;
    let keys = req
        .jobs
        .iter()
        .map(|k| {
            Digest::parse_hex(k)
                .map(|d| d.0.to_vec())
                .map_err(|_| Problem::bad_request(format!("not a job key: {k}")))
        })
        .collect::<Result<Vec<_>>>()?;
    // The jobs without a result first: a worker that still holds one gives
    // its result to nobody.
    sqlx::query("DELETE FROM jobs WHERE vault_id = $1 AND job_key = ANY($2) AND state <> 'done'")
        .bind(vault.0.as_slice())
        .bind(&keys)
        .execute(&state.db)
        .await?;
    let rows = sqlx::query(
        "SELECT digest, record_key, job_id FROM sidecars \
         WHERE vault_id = $1 AND source_version = ANY($2)",
    )
    .bind(vault.0.as_slice())
    .bind(&versions)
    .fetch_all(&state.db)
    .await?;
    delete_sidecars(&state, vault, &rows).await?;
    // Without its results a finished job would be offered again.
    let jobs: Vec<Vec<u8>> = rows.iter().filter_map(|r| r.get(2)).collect();
    sqlx::query("DELETE FROM jobs WHERE vault_id = $1 AND (job_id = ANY($2) OR job_key = ANY($3))")
        .bind(vault.0.as_slice())
        .bind(&jobs)
        .bind(&keys)
        .execute(&state.db)
        .await?;
    Ok(Json(wire::DerivativesDropped {
        dropped: rows.len() as u64,
    }))
}

/// The sidecars of a source version whose signer still holds derive,
/// without the pieces of a proxy, which its index names. The newest of each
/// role comes first; what does not fit in one answer is left out.
pub async fn get_sidecars(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    Query(q): Query<wire::SidecarQuery>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Sidecars>> {
    let vault = parse_id(&vault)?;
    let (index, _) = vault_auth(&state, vault, &headers, &method, &uri, &[], caps::READ).await?;
    let version = parse_id(&q.version)?;
    let rows = sqlx::query(
        "SELECT record_key, signer_device, signer_key, digest, role, length FROM sidecars \
         WHERE vault_id = $1 AND source_version = $2 AND role <> ALL($3) \
         AND ($4::text IS NULL OR role IN ($4, '')) ORDER BY published_at DESC, digest",
    )
    .bind(vault.0.as_slice())
    .bind(version.0.as_slice())
    .bind(PIECES)
    .bind(&q.role)
    .fetch_all(&state.db)
    .await?;
    let now = crate::now();
    let mut keys = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for r in rows {
        let device =
            Id::from_slice(&r.get::<Vec<u8>, _>(1)).map_err(|e| Problem::internal(e.message))?;
        let key: Vec<u8> = r.get(2);
        // A revoked worker's derivatives are never served.
        if !index
            .device_keys(device, caps::DERIVE, now)
            .iter()
            .any(|k| k.as_slice() == key.as_slice())
        {
            continue;
        }
        let record_key: String = r.get(0);
        let digest = Digest::from_slice(&r.get::<Vec<u8>, _>(3))
            .map_err(|e| Problem::internal(e.message))?;
        let newer = seen.entry(r.get(4)).or_default();
        let length = r.get::<Option<i64>, _>(5).unwrap_or(0) as u64;
        keys.push((*newer, record_key, digest, length));
        *newer += 1;
    }
    keys.sort_by_key(|(newer, ..)| *newer);
    let mut total = 0;
    keys.retain(|(.., length)| {
        let fits = total == 0 || total + length <= SIDECAR_ANSWER;
        total += if fits { *length } else { 0 };
        fits
    });
    // An outage is an error: without it, a client would take the preview for
    // one that was never made.
    let mut read = futures::stream::iter(keys)
        .map(|(_, key, digest, _)| {
            let state = &state;
            async move { crate::transfer::read_whole(state, &key, &digest).await }
        })
        .buffered(8);
    let mut sidecars = Vec::new();
    while let Some(b) = read.next().await {
        let Some(b) = b? else { continue };
        sidecars.push(wire::SidecarBytes { record: b.to_vec() });
    }
    Ok(Json(wire::Sidecars { sidecars }))
}

/// The role of the fragments of the content index.
const FRAGMENT: &str = "index";
/// The fragments of one page, and their bytes.
const FRAGMENTS: i64 = 200;
const FRAGMENTS_ANSWER: u64 = 4 << 20;

/// The fragments of the content index of a vault whose signers still hold
/// derive, in the order in which they came. The service knows them only by
/// their public role; what they hold is encrypted.
pub async fn list_fragments(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    Query(q): Query<wire::FragmentQuery>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Fragments>> {
    let vault = parse_id(&vault)?;
    let (index, _) = vault_auth(&state, vault, &headers, &method, &uri, &[], caps::READ).await?;
    let (micros, digest) = match q.after.split_once('-') {
        None if q.after.is_empty() => (0i64, Vec::new()),
        Some((m, d)) => match (m.parse(), hex::decode(d)) {
            (Ok(m), Ok(d)) => (m, d),
            _ => return Err(Problem::bad_request("the position")),
        },
        None => return Err(Problem::bad_request("the position")),
    };
    let rows = sqlx::query(
        "SELECT record_key, signer_device, signer_key, digest, length, \
           (extract(epoch FROM published_at) * 1000000)::bigint AS at, \
           (extract(epoch FROM now()) * 1000000)::bigint AS now \
         FROM sidecars WHERE vault_id = $1 AND role = $2 \
         AND ((extract(epoch FROM published_at) * 1000000)::bigint, digest) > ($3, $4) \
         ORDER BY at, digest LIMIT $5",
    )
    .bind(vault.0.as_slice())
    .bind(FRAGMENT)
    .bind(micros)
    .bind(&digest)
    .bind(FRAGMENTS)
    .fetch_all(&state.db)
    .await?;
    let whole = rows.len() as i64 == FRAGMENTS;
    let now = crate::now();
    let (mut total, mut more, mut next) = (0, whole, q.after.clone());
    let mut sidecars = Vec::new();
    for r in rows {
        let digest = Digest::from_slice(&r.get::<Vec<u8>, _>("digest"))
            .map_err(|e| Problem::internal(e.message))?;
        let device = Id::from_slice(&r.get::<Vec<u8>, _>("signer_device"))
            .map_err(|e| Problem::internal(e.message))?;
        let key: Vec<u8> = r.get("signer_key");
        let length = r.get::<Option<i64>, _>("length").unwrap_or(0) as u64;
        if total > 0 && total + length > FRAGMENTS_ANSWER {
            more = true;
            break;
        }
        // One that is published at this moment can still come before the last
        // of these, so the next request looks at the last seconds again.
        let (at, latest) = (r.get::<i64, _>("at"), r.get::<i64, _>("now") - 10_000_000);
        if at <= latest {
            next = format!("{at}-{}", digest.hex());
        }
        // A revoked worker's derivatives are never served.
        if !index
            .device_keys(device, caps::DERIVE, now)
            .iter()
            .any(|k| k.as_slice() == key.as_slice())
        {
            continue;
        }
        total += length;
        let record_key: String = r.get("record_key");
        if let Some(b) = crate::transfer::read_whole(&state, &record_key, &digest).await? {
            sidecars.push(wire::SidecarBytes { record: b.to_vec() });
        }
        // A page of new ones alone would come again and again.
        if more && at > latest {
            next = format!("{at}-{}", digest.hex());
        }
    }
    Ok(Json(wire::Fragments {
        sidecars,
        next,
        more,
    }))
}
