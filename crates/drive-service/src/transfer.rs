//! The transfer protocol on the relay route: upload sessions, segment
//! receipts after durable verification, manifests that match the receipts,
//! cancellation and ranged reads of visible versions.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use drive_archive::model::{caps, Manifest};
use drive_archive::record::{self, RecordType};
use drive_archive::{layout, Digest, Id};
use drive_protocol as wire;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;

use crate::problem::{Problem, Result};
use crate::storage::{verify_read_back, ObjectStat, StorageAdapter, StorageError};
use crate::vaults::{authorize, index_of, no_grant, VaultIndex};
use crate::{fault, parse_id, path_and_query, AppState, SharedState};

fn parse_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| Problem::bad_request(format!("the body: {e}")))
}

fn unprocessable(code: &'static str, message: impl Into<String>) -> Problem {
    Problem::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

fn storage_problem(e: StorageError) -> Problem {
    match e {
        StorageError::Conflict(m) => Problem::conflict("conflictingBytes", m),
        StorageError::InvalidRange => Problem::new(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "invalidRange",
            "the range is outside the object",
        ),
        StorageError::Failed(m) => Problem::unavailable("targetUnavailable", m, 5),
    }
}

async fn vault_index(state: &AppState, vault: Id) -> Result<VaultIndex> {
    let slot = state.vaults.slot(vault);
    let mut slot = slot.lock().await;
    index_of(state, &mut slot, vault).await
}

// -- startUpload ------------------------------------------------------------------

pub async fn start_upload(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse> {
    let vault = parse_id(&vault)?;
    let index = vault_index(&state, vault).await?;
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
    let req: wire::StartUpload = parse_json(&body)?;
    let operation = parse_id(&req.operation_id)?;
    if req.route != "relay" {
        return Err(Problem::conflict(
            "targetUnavailable",
            "no target of this service qualifies for direct transfers; use the relay",
        ));
    }
    let max = drive_archive::crypto::MAX_SEGMENT_CIPHERTEXT as u64 + 65536;
    if req.bounds.iter().any(|&b| b > max) || req.bounds.len() > 10_000_000 {
        return Err(Problem::bad_request(
            "a segment bound exceeds the largest segment",
        ));
    }
    if let Some(info) = session_by_operation(&state, vault, operation).await? {
        if info.1 != who.device {
            return Err(Problem::conflict(
                "operationConflict",
                "this operation belongs to another device",
            ));
        }
        return Ok((StatusCode::OK, Json(info.0)));
    }
    let requested: u64 = req.bounds.iter().sum();
    // Stored bytes plus the unconfirmed part of open sessions, and of fenced
    // ones whose writes have not settled.
    let used: i64 = sqlx::query_scalar(
        "SELECT coalesce((SELECT sum(r.length) FROM receipts r JOIN upload_sessions s \
           ON s.session_id = r.session_id WHERE s.vault_id = $1), 0)::bigint \
         + coalesce((SELECT sum(b) FROM upload_sessions s, unnest(s.bounds) b \
           WHERE s.vault_id = $1 AND (s.state = 'open' OR s.settling)), 0)::bigint",
    )
    .bind(vault.0.as_slice())
    .fetch_one(&state.db)
    .await?;
    if used as u64 + requested > state.limits.quota_bytes {
        return Err(Problem::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "quotaExceeded",
            "the upload does not fit in the quota of this vault",
        )
        .with(json!({"quotaBytes": state.limits.quota_bytes, "usedBytes": used})));
    }
    let session = Id::random();
    let bounds: Vec<i64> = req.bounds.iter().map(|&b| b as i64).collect();
    sqlx::query(
        "INSERT INTO upload_sessions (session_id, vault_id, operation_id, device_id, bounds, \
         target_id, state) VALUES ($1, $2, $3, $4, $5, $6, 'open') \
         ON CONFLICT (vault_id, operation_id) DO NOTHING",
    )
    .bind(session.0.as_slice())
    .bind(vault.0.as_slice())
    .bind(operation.0.as_slice())
    .bind(who.device.0.as_slice())
    .bind(&bounds)
    .bind(state.primary().target_id())
    .execute(&state.db)
    .await?;
    // A revocation that was accepted meanwhile did not see this session.
    let index = vault_index(&state, vault).await?;
    if index
        .device_keys(who.device, caps::CONTRIBUTE, crate::now())
        .is_empty()
    {
        sqlx::query("UPDATE upload_sessions SET state = 'fenced' WHERE session_id = $1")
            .bind(session.0.as_slice())
            .execute(&state.db)
            .await?;
        return Err(no_grant());
    }
    let (info, _) = session_by_operation(&state, vault, operation)
        .await?
        .ok_or_else(|| Problem::internal("an upload session disappeared"))?;
    Ok((StatusCode::CREATED, Json(info)))
}

async fn session_by_operation(
    state: &AppState,
    vault: Id,
    operation: Id,
) -> Result<Option<(wire::UploadSessionInfo, Id)>> {
    let Some(row) = sqlx::query(
        "SELECT s.session_id, s.device_id, cardinality(s.bounds), s.state, \
         (SELECT count(*) FROM receipts r WHERE r.session_id = s.session_id) \
         FROM upload_sessions s WHERE s.vault_id = $1 AND s.operation_id = $2",
    )
    .bind(vault.0.as_slice())
    .bind(operation.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    else {
        return Ok(None);
    };
    let device =
        Id::from_slice(&row.get::<Vec<u8>, _>(1)).map_err(|e| Problem::internal(e.message))?;
    Ok(Some((
        wire::UploadSessionInfo {
            session_id: hex::encode(row.get::<Vec<u8>, _>(0)),
            operation_id: operation.hex(),
            segment_count: row.get::<i32, _>(2) as u64,
            state: row.get(3),
            confirmed: row.get::<i64, _>(4) as u64,
        },
        device,
    )))
}

/// An upload session as the handlers need it.
struct SessionRow {
    id: Id,
    vault: Id,
    operation: Id,
    device: Id,
    bounds: Vec<i64>,
    state: String,
}

async fn load_session(state: &AppState, session: Id) -> Result<SessionRow> {
    let row = sqlx::query(
        "SELECT vault_id, operation_id, device_id, bounds, state FROM upload_sessions \
         WHERE session_id = $1",
    )
    .bind(session.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(Problem::not_found)?;
    let id = |i: usize| {
        Id::from_slice(&row.get::<Vec<u8>, _>(i)).map_err(|e| Problem::internal(e.message))
    };
    Ok(SessionRow {
        id: session,
        vault: id(0)?,
        operation: id(1)?,
        device: id(2)?,
        bounds: row.get(3),
        state: row.get(4),
    })
}

/// Authorizes a request on an upload session: the device that owns it,
/// with a contribute grant that is still current.
async fn session_request(
    state: &AppState,
    session: Id,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<SessionRow> {
    let s = load_session(state, session).await?;
    let index = vault_index(state, s.vault).await?;
    let who = authorize(
        state,
        &index,
        headers,
        method,
        &path_and_query(uri),
        body,
        caps::CONTRIBUTE,
    )
    .await?;
    if who.device != s.device {
        return Err(Problem::not_found());
    }
    Ok(s)
}

fn fenced(state: &str) -> Result<()> {
    if state != "open" {
        return Err(Problem::conflict(
            "sessionFenced",
            format!("the upload session is {state}"),
        ));
    }
    Ok(())
}

async fn touch(state: &AppState, session: Id) -> Result<()> {
    sqlx::query("UPDATE upload_sessions SET last_activity = now() WHERE session_id = $1")
        .bind(session.0.as_slice())
        .execute(&state.db)
        .await?;
    Ok(())
}

// -- putSegment ---------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SegmentQuery {
    attempt: String,
    object: String,
    length: u64,
    digest: String,
}

fn receipt_of(row: &sqlx::postgres::PgRow, index: u64) -> wire::Receipt {
    wire::Receipt {
        segment_index: index,
        attempt_id: hex::encode(row.get::<Vec<u8>, _>("attempt_id")),
        object_id: hex::encode(row.get::<Vec<u8>, _>("object_id")),
        length: row.get::<i64, _>("length") as u64,
        digest: hex::encode(row.get::<Vec<u8>, _>("digest")),
        target_id: row.get("target_id"),
    }
}

pub async fn put_segment(
    State(state): State<SharedState>,
    Path((session, index)): Path<(String, u64)>,
    Query(q): Query<SegmentQuery>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::Receipt>> {
    let session = parse_id(&session)?;
    let s = session_request(&state, session, &method, &uri, &headers, &body).await?;
    let attempt = parse_id(&q.attempt)?;
    let object = parse_id(&q.object)?;
    let digest = Digest::parse_hex(&q.digest)
        .map_err(|_| Problem::bad_request("the digest does not parse"))?;
    let Some(&bound) = s.bounds.get(index as usize) else {
        return Err(Problem::bad_request(
            "the segment index is outside the geometry",
        ));
    };
    if body.len() as u64 != q.length || q.length > bound as u64 {
        return Err(unprocessable(
            "lengthMismatch",
            "the body length differs from the declared length or the geometry",
        ));
    }
    if Digest::of(&body) != digest {
        return Err(unprocessable(
            "digestMismatch",
            "the body digest differs from the declared digest",
        ));
    }
    // The relay forwards only ciphertext: a segment record of age bytes.
    match record::parse(&body) {
        Ok(f)
            if f.record_type == RecordType::Segment
                && f.signatures.is_empty()
                && f.body.starts_with(b"age-encryption.org/v1\n") => {}
        _ => {
            return Err(unprocessable(
                "notCiphertext",
                "the body is not an encrypted data segment",
            ))
        }
    }

    // A confirmed segment returns its receipt for the same bytes.
    if let Some(row) = sqlx::query(
        "SELECT attempt_id, object_id, length, digest, target_id FROM receipts \
         WHERE session_id = $1 AND segment_index = $2",
    )
    .bind(session.0.as_slice())
    .bind(index as i64)
    .fetch_optional(&state.db)
    .await?
    {
        let r = receipt_of(&row, index);
        if r.digest == digest.hex() && r.length == q.length {
            return Ok(Json(r));
        }
        return Err(Problem::conflict(
            "conflictingBytes",
            "the segment is confirmed with other bytes",
        ));
    }

    // From here on whoever fences the session waits for this write, or this
    // write sees the fence.
    let _writing = state.writes.enter(session);
    // Record the attempt; a new attempt retires the older ones of the index.
    let mut tx = state.db.begin().await?;
    let now: String =
        sqlx::query_scalar("SELECT state FROM upload_sessions WHERE session_id = $1 FOR SHARE")
            .bind(session.0.as_slice())
            .fetch_one(&mut *tx)
            .await?;
    fenced(&now)?;
    let existing = sqlx::query(
        "SELECT object_id, length, digest, state FROM segment_attempts \
         WHERE session_id = $1 AND segment_index = $2 AND attempt_id = $3",
    )
    .bind(session.0.as_slice())
    .bind(index as i64)
    .bind(attempt.0.as_slice())
    .fetch_optional(&mut *tx)
    .await?;
    match existing {
        Some(row) => {
            let st: String = row.get(3);
            if st == "retired" {
                return Err(Problem::conflict(
                    "attemptRetired",
                    "this attempt was retired; a later attempt replaces it",
                ));
            }
            if row.get::<Vec<u8>, _>(0) != object.0
                || row.get::<i64, _>(1) as u64 != q.length
                || row.get::<Vec<u8>, _>(2) != digest.0
            {
                return Err(Problem::conflict(
                    "conflictingBytes",
                    "this attempt was sent with other bytes",
                ));
            }
        }
        None => {
            sqlx::query(
                "UPDATE segment_attempts SET state = 'retired' WHERE session_id = $1 \
                 AND segment_index = $2 AND state = 'writing'",
            )
            .bind(session.0.as_slice())
            .bind(index as i64)
            .execute(&mut *tx)
            .await?;
            let inserted = sqlx::query(
                "INSERT INTO segment_attempts (session_id, segment_index, attempt_id, object_id, \
                 length, digest, state) VALUES ($1, $2, $3, $4, $5, $6, 'writing') \
                 ON CONFLICT DO NOTHING",
            )
            .bind(session.0.as_slice())
            .bind(index as i64)
            .bind(attempt.0.as_slice())
            .bind(object.0.as_slice())
            .bind(q.length as i64)
            .bind(digest.0.as_slice())
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if inserted == 0 {
                return Err(Problem::conflict(
                    "conflictingBytes",
                    "the object identifier is used by another attempt",
                ));
            }
        }
    }
    tx.commit().await?;

    // The relay buffers at most its transfer budget across requests.
    let permits = (body.len() as u64).div_ceil(1024).max(1) as u32;
    let _permit = state
        .budget
        .acquire_many(permits)
        .await
        .map_err(|_| Problem::internal("the transfer budget closed"))?;
    let target = state.primary();
    let key = layout::object_key(&s.vault, &object);
    target
        .write_new(&key, body.clone())
        .await
        .map_err(storage_problem)?;
    fault::point("after-object-write");
    // A receipt is written only after a read back of the exact bytes.
    if !verify_read_back(target.as_ref(), &key, q.length, &digest)
        .await
        .map_err(storage_problem)?
    {
        return Err(Problem::unavailable(
            "targetUnavailable",
            "the stored object did not read back as sent",
            1,
        ));
    }

    let mut tx = state.db.begin().await?;
    let st: Option<String> = sqlx::query_scalar(
        "SELECT state FROM segment_attempts WHERE session_id = $1 AND segment_index = $2 \
         AND attempt_id = $3 FOR UPDATE",
    )
    .bind(session.0.as_slice())
    .bind(index as i64)
    .bind(attempt.0.as_slice())
    .fetch_optional(&mut *tx)
    .await?;
    if st.as_deref() == Some("retired") {
        return Err(Problem::conflict(
            "attemptRetired",
            "this attempt was retired while it was written; the later attempt wins",
        ));
    }
    let inserted = sqlx::query(
        "INSERT INTO receipts (session_id, segment_index, attempt_id, object_id, length, digest, \
         target_id) VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING",
    )
    .bind(session.0.as_slice())
    .bind(index as i64)
    .bind(attempt.0.as_slice())
    .bind(object.0.as_slice())
    .bind(q.length as i64)
    .bind(digest.0.as_slice())
    .bind(target.target_id())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query(
        "UPDATE segment_attempts SET state = CASE WHEN attempt_id = $3 AND $4 THEN 'won' \
         ELSE 'retired' END WHERE session_id = $1 AND segment_index = $2",
    )
    .bind(session.0.as_slice())
    .bind(index as i64)
    .bind(attempt.0.as_slice())
    .bind(inserted == 1)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    touch(&state, session).await?;
    fault::point("after-receipt");

    let row = sqlx::query(
        "SELECT attempt_id, object_id, length, digest, target_id FROM receipts \
         WHERE session_id = $1 AND segment_index = $2",
    )
    .bind(session.0.as_slice())
    .bind(index as i64)
    .fetch_one(&state.db)
    .await?;
    let r = receipt_of(&row, index);
    if r.attempt_id != attempt.hex() {
        return Err(Problem::conflict(
            "attemptRetired",
            "another attempt of this segment won",
        ));
    }
    Ok(Json(r))
}

// -- queryReceipts --------------------------------------------------------------------

#[derive(Deserialize)]
pub struct ReceiptsQuery {
    from: Option<u64>,
    limit: Option<u64>,
}

pub async fn query_receipts(
    State(state): State<SharedState>,
    Path(session): Path<String>,
    Query(q): Query<ReceiptsQuery>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::ReceiptsPage>> {
    let session = parse_id(&session)?;
    let s = session_request(&state, session, &method, &uri, &headers, &[]).await?;
    let count = s.bounds.len() as u64;
    let from = q.from.unwrap_or(0).min(count);
    let limit = q.limit.unwrap_or(1000).clamp(1, 10_000);
    let end = (from + limit).min(count);
    let rows = sqlx::query(
        "SELECT segment_index, attempt_id, object_id, length, digest, target_id FROM receipts \
         WHERE session_id = $1 AND segment_index >= $2 AND segment_index < $3 \
         ORDER BY segment_index",
    )
    .bind(session.0.as_slice())
    .bind(from as i64)
    .bind(end as i64)
    .fetch_all(&state.db)
    .await?;
    let confirmed: Vec<wire::Receipt> = rows
        .iter()
        .map(|row| receipt_of(row, row.get::<i64, _>("segment_index") as u64))
        .collect();
    let mut missing = Vec::new();
    let mut at = from;
    for r in &confirmed {
        if r.segment_index > at {
            missing.push([at, r.segment_index]);
        }
        at = r.segment_index + 1;
    }
    if at < end {
        missing.push([at, end]);
    }
    Ok(Json(wire::ReceiptsPage {
        confirmed,
        missing,
        next: (end < count).then_some(end),
    }))
}

// -- putManifest ------------------------------------------------------------------------

pub async fn put_manifest(
    State(state): State<SharedState>,
    Path(session): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::ManifestReceipt>> {
    let session = parse_id(&session)?;
    let s = session_request(&state, session, &method, &uri, &headers, &body).await?;
    let req: wire::PutManifest = parse_json(&body)?;
    let opened = Manifest::open(&req.manifest)
        .map_err(|e| unprocessable("signatureInvalid", format!("the manifest: {}", e.message)))?;
    let m = &opened.manifest;
    let digest = opened.digest;
    if let Some(row) = sqlx::query(
        "SELECT version_id, record_key FROM manifests WHERE vault_id = $1 AND digest = $2",
    )
    .bind(s.vault.0.as_slice())
    .bind(digest.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    {
        return Ok(Json(wire::ManifestReceipt {
            digest: digest.hex(),
            version_id: hex::encode(row.get::<Vec<u8>, _>(0)),
            key: row.get(1),
        }));
    }
    fenced(&s.state)?;
    let _writing = state.writes.enter(session);
    let index = vault_index(&state, s.vault).await?;
    if m.vault_id != s.vault
        || m.signer_device != s.device
        || !index
            .device_keys(s.device, caps::CONTRIBUTE, crate::now())
            .contains(&opened.signer_key)
    {
        return Err(unprocessable(
            "bindingMismatch",
            "the manifest is not signed by the device of this session for this vault",
        ));
    }
    if m.segments.len() != s.bounds.len() {
        return Err(unprocessable(
            "bindingMismatch",
            "the manifest has another segment count than the session",
        ));
    }
    let rows = sqlx::query(
        "SELECT segment_index, object_id, length, digest FROM receipts WHERE session_id = $1 \
         ORDER BY segment_index",
    )
    .bind(session.0.as_slice())
    .fetch_all(&state.db)
    .await?;
    if rows.len() != m.segments.len() {
        let have: Vec<i64> = rows.iter().map(|r| r.get(0)).collect();
        let missing: Vec<u64> = (0..m.segments.len() as i64)
            .filter(|i| !have.contains(i))
            .map(|i| i as u64)
            .collect();
        return Err(
            Problem::conflict("missingReceipts", "some segments have no receipt")
                .with(json!({ "segments": missing })),
        );
    }
    let mut stored = 0u64;
    for (seg, row) in m.segments.iter().zip(&rows) {
        if row.get::<Vec<u8>, _>(1) != seg.object_id.0
            || row.get::<i64, _>(2) as u64 != seg.ciphertext_length
            || row.get::<Vec<u8>, _>(3) != seg.ciphertext_digest.0
        {
            return Err(unprocessable(
                "bindingMismatch",
                "the public part of the manifest does not match the receipts",
            ));
        }
        stored += seg.ciphertext_length;
    }
    let target = state.primary();
    let key = layout::new_record_key(&s.vault);
    let bytes = Bytes::from(req.manifest.clone());
    target
        .write_new(&key, bytes.clone())
        .await
        .map_err(storage_problem)?;
    if !verify_read_back(target.as_ref(), &key, bytes.len() as u64, &digest)
        .await
        .map_err(storage_problem)?
    {
        return Err(Problem::unavailable(
            "targetUnavailable",
            "the stored manifest did not read back as sent",
            1,
        ));
    }
    let segments: Vec<String> = m.segments.iter().map(|g| g.object_id.hex()).collect();
    sqlx::query(
        "INSERT INTO manifests (vault_id, digest, version_id, session_id, record_key, \
         stored_bytes, segments, bytes) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT DO NOTHING",
    )
    .bind(s.vault.0.as_slice())
    .bind(digest.0.as_slice())
    .bind(m.version_id.0.as_slice())
    .bind(session.0.as_slice())
    .bind(&key)
    .bind(stored as i64)
    .bind(serde_json::to_value(&segments).unwrap_or_default())
    .bind((bytes.len() <= crate::catalog::KEPT_BYTES).then_some(&bytes[..]))
    .execute(&state.db)
    .await?;
    touch(&state, session).await?;
    let key: String =
        sqlx::query_scalar("SELECT record_key FROM manifests WHERE vault_id = $1 AND digest = $2")
            .bind(s.vault.0.as_slice())
            .bind(digest.0.as_slice())
            .fetch_one(&state.db)
            .await?;
    Ok(Json(wire::ManifestReceipt {
        digest: digest.hex(),
        version_id: m.version_id.hex(),
        key,
    }))
}

// -- cancelUpload --------------------------------------------------------------------------

pub async fn cancel_upload(
    State(state): State<SharedState>,
    Path(session): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::UploadSessionInfo>> {
    let session = parse_id(&session)?;
    let s = session_request(&state, session, &method, &uri, &headers, &body).await?;
    let req: wire::CancelUpload = parse_json(&body)?;
    if parse_id(&req.operation_id)? != s.operation {
        return Err(Problem::conflict(
            "operationConflict",
            "the operation does not own this session",
        ));
    }
    sqlx::query(
        "UPDATE upload_sessions SET state = 'fenced', settling = true \
         WHERE session_id = $1 AND state = 'open'",
    )
    .bind(s.id.0.as_slice())
    .execute(&state.db)
    .await?;
    // Outstanding writes settle before the answer, so that capacity is
    // released only after them.
    let _ = tokio::time::timeout(
        Duration::from_secs(60),
        release_settled(&state, vec![session]),
    )
    .await;
    let (info, _) = session_by_operation(&state, s.vault, s.operation)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok(Json(info))
}

/// Fences the open upload sessions of devices that a revision revoked, in
/// the transaction that accepts it, and returns them.
pub(crate) async fn fence_devices(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    vault: Id,
    devices: &[Id],
) -> std::result::Result<Vec<Id>, sqlx::Error> {
    if devices.is_empty() {
        return Ok(Vec::new());
    }
    let devices: Vec<Vec<u8>> = devices.iter().map(|d| d.0.to_vec()).collect();
    let rows: Vec<Vec<u8>> = sqlx::query_scalar(
        "UPDATE upload_sessions SET state = 'fenced', settling = true \
         WHERE vault_id = $1 AND device_id = ANY($2) AND state = 'open' RETURNING session_id",
    )
    .bind(vault.0.as_slice())
    .bind(&devices)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.iter().filter_map(|s| Id::from_slice(s).ok()).collect())
}

/// Releases the capacity of fenced sessions, each once its writes in flight
/// settled. The work goes on when nobody waits for it.
pub(crate) fn release_settled(
    state: &SharedState,
    sessions: Vec<Id>,
) -> tokio::task::JoinHandle<()> {
    let state = state.clone();
    tokio::spawn(async move {
        for session in sessions {
            state.writes.settled(session).await;
            let released =
                sqlx::query("UPDATE upload_sessions SET settling = false WHERE session_id = $1")
                    .bind(session.0.as_slice())
                    .execute(&state.db)
                    .await;
            // The next start releases it otherwise.
            if let Err(e) = released {
                tracing::warn!("upload session {session} keeps its capacity: {e}");
            }
        }
    })
}

/// At start no write is in flight, so every fenced session releases its
/// capacity.
pub async fn reconcile(state: &AppState) -> std::result::Result<(), String> {
    sqlx::query("UPDATE upload_sessions SET settling = false WHERE settling")
        .execute(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

// -- readRange ---------------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct ReadQuery {
    version: String,
    /// The provider version of the object, where the target has versions.
    #[serde(default)]
    pin: Option<String>,
    /// Which of the targets that hold the object answers, from 0 in the
    /// order in which the service tries them. A client that got damaged
    /// bytes asks for the next one.
    #[serde(default)]
    replica: Option<u32>,
}

fn parse_range(value: &str, len: u64) -> Option<(u64, u64)> {
    let spec = value.strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        if n == 0 {
            return None;
        }
        (len.saturating_sub(n), len)
    } else {
        let start: u64 = a.parse().ok()?;
        let end = if b.is_empty() {
            len
        } else {
            b.parse::<u64>().ok()?.saturating_add(1).min(len)
        };
        (start, end)
    };
    (start < end && end <= len).then_some((start, end))
}

pub async fn read_range(
    State(state): State<SharedState>,
    Path((vault, object)): Path<(String, String)>,
    Query(q): Query<ReadQuery>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Response> {
    let vault = parse_id(&vault)?;
    let object = parse_id(&object)?;
    let version = parse_id(&q.version)?;
    let index = vault_index(&state, vault).await?;
    authorize(
        &state,
        &index,
        &headers,
        &method,
        &path_and_query(&uri),
        &[],
        caps::READ,
    )
    .await?;
    // Only objects of a visible version are readable.
    let found: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM manifests WHERE vault_id = $1 AND version_id = $2 AND visible \
         AND segments ? $3",
    )
    .bind(vault.0.as_slice())
    .bind(version.0.as_slice())
    .bind(object.hex())
    .fetch_one(&state.db)
    .await?;
    if found == 0 {
        return Err(Problem::not_found());
    }
    let key = layout::object_key(&vault, &object);
    let (target, stat) = holder(&state, &vault, &key, q.replica.unwrap_or(0)).await?;
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (start, end, partial) = match range {
        None => (0, stat.length, false),
        Some(r) => match parse_range(r, stat.length) {
            Some((s, e)) => (s, e, true),
            None => {
                let mut resp = Problem::new(
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    "invalidRange",
                    "the range is outside the object",
                )
                .into_response();
                if let Ok(v) = format!("bytes */{}", stat.length).parse() {
                    resp.headers_mut().insert(header::CONTENT_RANGE, v);
                }
                return Ok(resp);
            }
        },
    };
    let bytes = target
        // A pin names a version on the primary.
        .range_read(
            &key,
            start..end,
            q.pin
                .as_deref()
                .filter(|_| target.target_id() == state.primary().target_id()),
        )
        .await
        .map_err(storage_problem)?;
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, bytes.len());
    builder = if partial {
        builder.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{}", end - 1, stat.length),
        )
    } else {
        builder.status(StatusCode::OK)
    };
    builder
        .body(Body::from(bytes))
        .map_err(|e| Problem::internal(e.to_string()))
}

/// The first target that has the object, the primary before the replicas.
/// The object counts as missing only when every target answered and still
/// shows other objects of the vault: a disk that is not mounted is a target
/// that is away, and the client waits for it. With `skip`, that many
/// targets that hold the object are passed over; past the last one nothing
/// matches.
async fn holder(
    state: &AppState,
    vault: &Id,
    key: &str,
    skip: u32,
) -> Result<(Arc<dyn StorageAdapter>, ObjectStat)> {
    let mut away = None;
    let mut held = 0;
    for target in &state.targets {
        match target.stat(key).await {
            Ok(Some(stat)) if held == skip => return Ok((target.clone(), stat)),
            Ok(Some(_)) => held += 1,
            Ok(None) => {
                let folder = format!("{}{}/", layout::OBJECTS_PREFIX, vault.hex());
                match target.list_for_recovery(&folder, None, 1).await {
                    Ok(l) if !l.is_empty() => {}
                    Ok(_) => {
                        away.get_or_insert(StorageError::Failed(format!(
                            "{} shows no object of this vault",
                            target.target_id()
                        )));
                    }
                    Err(e) => {
                        away.get_or_insert(e);
                    }
                }
            }
            Err(e) => {
                away.get_or_insert(e);
            }
        }
    }
    Err(match away {
        Some(e) => storage_problem(e),
        None if skip > 0 => Problem::not_found(),
        None => {
            tracing::error!("object {key} is missing on every target");
            Problem::new(
                StatusCode::GONE,
                "objectMissing",
                "the object is missing on every storage target",
            )
        }
    })
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-9", 100), Some((0, 10)));
        assert_eq!(parse_range("bytes=90-", 100), Some((90, 100)));
        assert_eq!(parse_range("bytes=-10", 100), Some((90, 100)));
        assert_eq!(parse_range("bytes=95-200", 100), Some((95, 100)));
        assert_eq!(parse_range("bytes=100-", 100), None);
        assert_eq!(parse_range("bytes=5-1", 100), None);
        assert_eq!(parse_range("bytes=0-1,4-5", 100), None);
        assert_eq!(parse_range("items=0-1", 100), None);
    }
}
