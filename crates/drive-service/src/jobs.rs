//! The job protocol: opaque processing jobs between devices, and the
//! publication of media sidecars. The service sees job identifiers, keys,
//! state and lease holders, never the kind, recipe or input. It refuses a
//! result whose lease epoch is stale, whose job is done, or whose device no
//! longer holds derive, and it never serves a sidecar of a device that has
//! lost derive, such as a revoked worker. Clients check every binding again
//! before they show a derivative.

use axum::body::Bytes as BodyBytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::Json;
use bytes::Bytes;
use drive_archive::model::{caps, Sidecar};
use drive_archive::{layout, Digest, Id};
use drive_protocol as wire;
use drive_protocol::job::JobDetails;
use serde::Deserialize;
use sqlx::Row;

use crate::problem::{Problem, Result};
use crate::storage::verify_read_back;
use crate::vaults::{authorize, index_of, Authorized, VaultIndex};
use crate::{parse_id, path_and_query, AppState, SharedState};

/// Attempts before a job is marked failed.
pub const MAX_ATTEMPTS: i32 = 3;

fn unprocessable(code: &'static str, message: impl Into<String>) -> Problem {
    Problem::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

async fn vault_auth(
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
    sqlx::query(
        "INSERT INTO jobs (job_id, vault_id, job_key, creator_device, details, signature) \
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (vault_id, job_key) DO NOTHING",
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

pub async fn list_offers(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Jobs>> {
    let vault = parse_id(&vault)?;
    let (index, _) = vault_auth(&state, vault, &headers, &method, &uri, &[], caps::DERIVE).await?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM jobs WHERE vault_id = $1 AND (state IN ('open', 'done') \
         OR (state = 'leased' AND lease_until < now())) ORDER BY created_at LIMIT 200"
    )))
    .bind(vault.0.as_slice())
    .fetch_all(&state.db)
    .await?;
    let mut jobs = Vec::new();
    for r in &rows {
        let mut j = info(r);
        if j.state == "done" {
            if !orphaned(&state, &index, &r.get::<Vec<u8>, _>("job_id")).await? {
                continue;
            }
            j.state = "open".into();
        }
        jobs.push(j);
        if jobs.len() == 50 {
            break;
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
    let reopen = orphaned(&state, &index, &job.0).await?;
    let row = sqlx::query(
        "UPDATE jobs SET state = 'leased', lease_epoch = lease_epoch + 1, lease_holder = $2, \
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
    state: &AppState,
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
    let key = layout::new_sidecar_key(&vault, &s.source_version);
    let target = state.primary();
    target
        .write_new(&key, Bytes::from(record.to_vec()))
        .await
        .map_err(|e| Problem::unavailable("targetUnavailable", e.to_string(), 5))?;
    if !verify_read_back(target.as_ref(), &key, record.len() as u64, &digest)
        .await
        .map_err(|e| Problem::unavailable("targetUnavailable", e.to_string(), 5))?
    {
        return Err(Problem::unavailable(
            "targetUnavailable",
            "a sidecar did not read back as sent",
            5,
        ));
    }
    sqlx::query(
        "INSERT INTO sidecars (vault_id, digest, job_id, source_version, record_key, signer_device, signer_key) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING",
    )
    .bind(vault.0.as_slice())
    .bind(digest.0.as_slice())
    .bind(job.map(|(j, _)| j.0.to_vec()))
    .bind(s.source_version.0.as_slice())
    .bind(&key)
    .bind(who.device.0.as_slice())
    .bind(opened.signer_key.as_slice())
    .execute(&state.db)
    .await?;
    Ok(digest)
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
    if req.sidecars.is_empty() {
        return Err(Problem::bad_request("a result has at least one sidecar"));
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
    Ok(Json(info(&row)))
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
         state = CASE WHEN attempts + 1 >= $5 THEN 'failed' ELSE 'open' END \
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
    let req: wire::PublishSidecars = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    if req.sidecars.is_empty() || req.sidecars.len() > 64 {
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

#[derive(Deserialize)]
pub struct SidecarQuery {
    version: String,
}

/// The sidecars of a source version whose signer still holds derive.
pub async fn get_sidecars(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    Query(q): Query<SidecarQuery>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Sidecars>> {
    let vault = parse_id(&vault)?;
    let (index, _) = vault_auth(&state, vault, &headers, &method, &uri, &[], caps::READ).await?;
    let version = parse_id(&q.version)?;
    let rows = sqlx::query(
        "SELECT record_key, signer_device, signer_key, digest FROM sidecars \
         WHERE vault_id = $1 AND source_version = $2 ORDER BY published_at",
    )
    .bind(vault.0.as_slice())
    .bind(version.0.as_slice())
    .fetch_all(&state.db)
    .await?;
    let now = crate::now();
    let mut out = Vec::new();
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
        if let Ok(Some(bytes)) = state.primary().read(&record_key, 64 * 1024 * 1024).await {
            if Digest::of(&bytes) == digest {
                out.push(wire::SidecarBytes {
                    record: bytes.to_vec(),
                });
            }
        }
    }
    Ok(Json(wire::Sidecars { sidecars: out }))
}
