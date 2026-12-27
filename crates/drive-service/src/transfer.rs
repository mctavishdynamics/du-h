//! The transfer protocol on the relay route: upload sessions, segment
//! receipts after durable verification, manifests that match the receipts,
//! cancellation and ranged reads of visible versions.

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{OriginalUri, Path, Query, Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use drive_archive::model::{caps, Manifest};
use drive_archive::record::{self, RecordType};
use drive_archive::{layout, Digest, Id};
use drive_protocol as wire;
use futures::StreamExt;
use serde_json::json;
use sqlx::Row;

use crate::config::Limits;
use crate::problem::{Problem, Result};
use crate::storage::{verify_read_back, StorageError};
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
        StorageError::Failed(m) | StorageError::Damaged(m) => {
            tracing::warn!("{m}");
            Problem::unavailable("targetUnavailable", "the storage does not answer", 5)
        }
    }
}

pub(crate) async fn vault_index(state: &AppState, vault: Id) -> Result<VaultIndex> {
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
    if req.targets.len() > 16 || req.targets.iter().any(|t| t.len() > 64) {
        return Err(Problem::bad_request("too many or too long targets"));
    }
    crate::accounts::may_store(&state, vault, &headers).await?;
    let one = [(operation, req.bounds)];
    open_sessions(&state, vault, &who, &one, &req.targets, None).await?;
    let (info, _) = session_by_operation(&state, vault, operation)
        .await?
        .ok_or_else(|| Problem::internal("an upload session disappeared"))?;
    Ok((StatusCode::CREATED, Json(info)))
}

/// Opens a session for each operation and reserves the space of all of them,
/// or of none. A download from the web is kept in the same transaction, with
/// the sessions in the order of the operations.
pub(crate) async fn open_sessions(
    state: &AppState,
    vault: Id,
    who: &crate::vaults::Authorized,
    all: &[(Id, Vec<u64>)],
    targets: &[String],
    fetch: Option<&crate::fetches::New>,
) -> Result<()> {
    let requested: u64 = all.iter().flat_map(|(_, bounds)| bounds).sum();
    // The device may have been removed since the first look. No commit comes
    // in between now.
    let slot = state.vaults.slot(vault);
    let mut slot = slot.lock().await;
    let index = index_of(state, &mut slot, vault).await?;
    if index
        .device_keys(who.device, caps::CONTRIBUTE, crate::now())
        .is_empty()
    {
        return Err(no_grant());
    }
    let one_by_one = state.landing.lock().await;
    let mut landings = Vec::with_capacity(all.len());
    for (_, bounds) in all {
        landings.push(crate::placement::land(state, bounds, targets).await?);
    }
    let mut tx = state.db.begin().await?;
    // Two uploads that start at once each see the reservation of the other,
    // also in two vaults that share a quota.
    sqlx::query(
        "SELECT 1 FROM vaults WHERE account = (SELECT account FROM vaults WHERE vault_id = $1) \
         ORDER BY vault_id FOR NO KEY UPDATE",
    )
    .bind(vault.0.as_slice())
    .execute(&mut *tx)
    .await?;
    let usage = usage_of(state, &mut tx, vault).await?;
    let full = usage.used_bytes + usage.reserved_bytes + requested > usage.quota_bytes;
    if full && who.member.is_some() {
        return Err(Problem::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "quotaExceeded",
            "the storage of the owner of this folder has no room for the upload",
        ));
    }
    if full {
        return Err(Problem::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "quotaExceeded",
            "the upload does not fit in the quota of this vault",
        )
        .with(serde_json::to_value(usage).unwrap_or_default()));
    }
    let mut sessions = Vec::with_capacity(all.len());
    for ((operation, bounds), landing) in all.iter().zip(&landings) {
        let session = Id::random();
        let bounds: Vec<i64> = bounds.iter().map(|&b| b as i64).collect();
        let new = sqlx::query(
            "INSERT INTO upload_sessions (session_id, vault_id, operation_id, device_id, bounds, \
             target_id, wanted, state) VALUES ($1, $2, $3, $4, $5, $6, $7, 'open') \
             ON CONFLICT (vault_id, operation_id) DO NOTHING",
        )
        .bind(session.0.as_slice())
        .bind(vault.0.as_slice())
        .bind(operation.0.as_slice())
        .bind(who.device.0.as_slice())
        .bind(&bounds)
        .bind(state.targets[landing[0].2].target_id())
        .bind(targets)
        .execute(&mut *tx)
        .await?;
        if new.rows_affected() == 1 {
            crate::placement::keep_landing(state, &mut tx, &session.0, landing).await?;
        }
        sessions.push(session);
    }
    if let Some(new) = fetch {
        new.keep(&mut tx, vault, who.device, &sessions).await?;
    }
    tx.commit().await?;
    drop(one_by_one);
    drop(slot);
    Ok(())
}

/// The vaults that count for one quota: the shared ones of the owner, with this
/// one or, for a shared one, with the fullest that is not shared. Several
/// vaults that nobody shares keep a quota each, as they always had.
const TOGETHER: &str = "SELECT v.vault_id FROM vaults v JOIN vaults me ON me.vault_id = $1 \
     AND v.account = me.account WHERE v.shared OR v.vault_id = $1 OR me.shared AND v.vault_id = \
     (SELECT m.vault_id FROM vaults m LEFT JOIN vault_usage u USING (vault_id) \
      WHERE m.account = me.account AND NOT m.shared \
      ORDER BY coalesce(u.stored_bytes, 0) DESC, m.vault_id LIMIT 1)";

/// What a vault stores, and what its open uploads may still store, with the
/// shared vaults of the same owner. An upload
/// that was ended counts until its last write in flight settled. An object
/// that was purged or cleaned up is in neither.
pub(crate) async fn usage_of(
    state: &AppState,
    db: &mut sqlx::PgConnection,
    vault: Id,
) -> Result<wire::Usage> {
    // On a deployment with several accounts all vaults of one share its quota.
    let quota = crate::accounts::quota_of(state, db, vault).await?;
    let together = match quota {
        Some(_) => {
            "SELECT v.vault_id FROM vaults v JOIN vaults me ON me.vault_id = $1 \
             AND v.account = me.account"
        }
        None => TOGETHER,
    };
    let busy: Vec<Vec<u8>> = state.writes.busy().iter().map(|s| s.0.to_vec()).collect();
    let (used, reserved): (i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH together AS ({together}) SELECT coalesce((SELECT sum(stored_bytes) FROM vault_usage \
           WHERE vault_id IN (SELECT vault_id FROM together)), 0)::bigint, \
         coalesce((SELECT sum(b.bound) FROM upload_sessions s, \
             unnest(s.bounds) WITH ORDINALITY b (bound, n) \
           WHERE s.vault_id IN (SELECT vault_id FROM together) AND (s.state = 'open' \
               OR s.state = 'fenced' AND s.session_id = ANY($2)) AND NOT EXISTS (SELECT 1 FROM receipts r \
             WHERE r.session_id = s.session_id AND r.segment_index = b.n - 1)), 0)::bigint",
    )))
    .bind(vault.0.as_slice())
    .bind(busy)
    .fetch_one(db)
    .await?;
    Ok(wire::Usage {
        used_bytes: used as u64,
        reserved_bytes: reserved as u64,
        quota_bytes: quota.unwrap_or(state.limits.quota_bytes),
    })
}

/// The used and the free space of a vault, cheap enough to ask before each
/// batch of uploads.
pub async fn get_usage(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Usage>> {
    let vault = parse_id(&vault)?;
    let member =
        crate::members::by_member(&state, vault, &method, &uri, &headers, caps::READ).await?;
    let mut db = state.db.acquire().await?;
    let usage = usage_of(&state, &mut db, vault).await?;
    Ok(Json(if member {
        crate::members::own_usage(usage)
    } else {
        usage
    }))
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
pub(crate) struct SessionRow {
    pub(crate) id: Id,
    pub(crate) vault: Id,
    pub(crate) operation: Id,
    pub(crate) device: Id,
    pub(crate) bounds: Vec<i64>,
    pub(crate) state: String,
}

pub(crate) async fn load_session(state: &AppState, session: Id) -> Result<SessionRow> {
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
pub(crate) async fn session_request(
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

pub(crate) fn fenced(s: &SessionRow) -> Result<()> {
    if s.state != "open" {
        return Err(Problem::conflict(
            "sessionFenced",
            format!("the upload session is {}", s.state),
        ));
    }
    Ok(())
}

/// Locks a session until the end of the transaction and refuses when it is
/// not open any more: a cancel then waits for the write, or the write sees
/// the cancel.
pub(crate) async fn still_open(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    s: &SessionRow,
) -> Result<()> {
    let now: String =
        sqlx::query_scalar("SELECT state FROM upload_sessions WHERE session_id = $1 FOR SHARE")
            .bind(s.id.0.as_slice())
            .fetch_one(&mut **tx)
            .await?;
    if now != "open" {
        return Err(Problem::conflict(
            "sessionFenced",
            format!("the upload session is {now}"),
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

// -- the transfer budget -------------------------------------------------------------

/// The budget in permits of a KiB.
pub(crate) fn budget_permits(limits: &Limits) -> u32 {
    let most = tokio::sync::Semaphore::MAX_PERMITS as u64;
    (limits.transfer_budget_bytes / 1024).clamp(1, most.min(u64::from(u32::MAX))) as u32
}

/// How long a transfer waits for its share before the client tries again.
const SHARE_WAIT: Duration = Duration::from_secs(30);

/// A body that stands still for this long gives its share back.
const BODY_STALL: Duration = Duration::from_secs(60);

/// The same for a client that does not take what it asked for. A player that
/// pauses may be slower.
const READER_STALL: Duration = Duration::from_secs(300);

/// Takes a share of the budget for `bytes` in memory. A share larger than
/// the whole budget waits for all of it, never for ever.
pub(crate) async fn share(
    state: &AppState,
    bytes: u64,
) -> Result<tokio::sync::OwnedSemaphorePermit> {
    let permits = bytes
        .div_ceil(1024)
        .clamp(1, u64::from(budget_permits(&state.limits)));
    let wait = state.budget.clone().acquire_many_owned(permits as u32);
    match tokio::time::timeout(SHARE_WAIT, wait).await {
        Ok(Ok(permit)) => Ok(permit),
        Ok(Err(_)) => Err(Problem::internal("the transfer budget closed")),
        Err(_) => Err(Problem::unavailable(
            "transferBusy",
            "the service transfers as much as it may at once",
            5,
        )),
    }
}

/// Reads the body of a segment only within the transfer budget: twice its
/// length, since the read back of the stored object is in memory too.
pub async fn within_budget(
    State(state): State<SharedState>,
    request: Request,
    next: Next,
) -> Result<Response> {
    let length: u64 = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| {
            Problem::new(
                StatusCode::LENGTH_REQUIRED,
                "lengthRequired",
                "a segment is sent with its length",
            )
        })?;
    if length > drive_archive::crypto::MAX_SEGMENT_CIPHERTEXT as u64 + 2 * 65536 {
        return Err(Problem::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "bodyTooLarge",
            "the body is larger than a segment",
        ));
    }
    let _share = share(&state, 2 * length).await?;
    let (parts, body) = request.into_parts();
    let mut stream = body.into_data_stream();
    let mut bytes = Vec::with_capacity(length as usize);
    loop {
        match tokio::time::timeout(BODY_STALL, stream.next()).await {
            Ok(None) => break,
            Ok(Some(Ok(chunk))) if bytes.len() + chunk.len() <= length as usize => {
                bytes.extend_from_slice(&chunk);
            }
            Ok(Some(_)) => return Err(Problem::bad_request("the body did not arrive as declared")),
            Err(_) => {
                return Err(Problem::new(
                    StatusCode::REQUEST_TIMEOUT,
                    "bodyStalled",
                    "the body stood still for a minute",
                )
                .retry(1))
            }
        }
    }
    let request = Request::from_parts(parts, Body::from(bytes));
    Ok(next.run(request).await)
}

/// A body that holds its share of the budget until the client took it.
pub(crate) fn body_within(bytes: Bytes, share: tokio::sync::OwnedSemaphorePermit) -> Body {
    let (to, from) = tokio::sync::mpsc::channel::<std::result::Result<Bytes, std::io::Error>>(1);
    tokio::spawn(async move {
        let _share = share;
        let mut rest = bytes;
        while !rest.is_empty() {
            let part = rest.split_to(rest.len().min(256 * 1024));
            // The client is gone, or takes nothing: the answer ends short of
            // its length, which the client sees.
            if to.send_timeout(Ok(part), READER_STALL).await.is_err() {
                return;
            }
        }
    });
    Body::from_stream(futures::stream::unfold(from, |mut from| async move {
        from.recv().await.map(|part| (part, from))
    }))
}

// -- putSegment ---------------------------------------------------------------------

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
    Query(q): Query<wire::SegmentQuery>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::Receipt>> {
    let session = parse_id(&session)?;
    // Before the look at the session: a cancel that comes now waits for this
    // write, and one that came before is seen.
    let _writing = state.writes.enter(session);
    let s = session_request(&state, session, &method, &uri, &headers, &body).await?;
    crate::accounts::may_store(&state, s.vault, &headers).await?;
    store_segment(&state, &s, index, &q, body).await.map(Json)
}

/// Checks one encrypted segment, stores it, reads it back and gives its
/// receipt. The caller was allowed to write into the session, and has entered
/// its writes.
pub(crate) async fn store_segment(
    state: &AppState,
    s: &SessionRow,
    index: u64,
    q: &wire::SegmentQuery,
    body: Bytes,
) -> Result<wire::Receipt> {
    let session = s.id;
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
            return Ok(r);
        }
        return Err(Problem::conflict(
            "conflictingBytes",
            "the segment is confirmed with other bytes",
        ));
    }
    fenced(s)?;

    // Record the attempt; a new attempt retires the older ones of the index.
    let mut tx = state.db.begin().await?;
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

    fault::pause("before-object-write").await;
    let at = crate::placement::landing_of(state, session, index, q.length).await?;
    let target = &state.targets[at];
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
    still_open(&mut tx, s).await?;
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
    if inserted == 1 {
        crate::replicate::record_in(
            &mut tx,
            target.target_id(),
            s.vault,
            &key,
            q.length,
            &digest,
        )
        .await?;
    }
    sqlx::query(
        "UPDATE segment_attempts SET state = CASE WHEN attempt_id = $3 AND $4 THEN 'won' \
         ELSE 'retired' END WHERE session_id = $1 AND segment_index = $2 AND state <> 'won'",
    )
    .bind(session.0.as_slice())
    .bind(index as i64)
    .bind(attempt.0.as_slice())
    .bind(inserted == 1)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    touch(state, session).await?;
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
    Ok(r)
}

// -- queryReceipts --------------------------------------------------------------------

pub async fn query_receipts(
    State(state): State<SharedState>,
    Path(session): Path<String>,
    Query(q): Query<wire::ReceiptsQuery>,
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
    let _writing = state.writes.enter(session);
    let s = session_request(&state, session, &method, &uri, &headers, &body).await?;
    crate::accounts::may_store(&state, s.vault, &headers).await?;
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
    fenced(&s)?;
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
    let mut tx = state.db.begin().await?;
    still_open(&mut tx, &s).await?;
    sqlx::query(
        "INSERT INTO manifests (vault_id, digest, version_id, session_id, record_key, \
         stored_bytes, segments, bytes, access_epoch) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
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
    .bind(m.access_epoch as i64)
    .execute(&mut *tx)
    .await?;
    crate::replicate::record_in(
        &mut tx,
        target.target_id(),
        s.vault,
        &key,
        bytes.len() as u64,
        &digest,
    )
    .await?;
    tx.commit().await?;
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
        "UPDATE upload_sessions SET state = 'fenced' WHERE session_id = $1 AND state = 'open'",
    )
    .bind(s.id.0.as_slice())
    .execute(&state.db)
    .await?;
    // Outstanding writes settle before the answer, so that capacity is
    // released only after them.
    state.writes.settled(session, Duration::from_secs(60)).await;
    let (info, _) = session_by_operation(&state, s.vault, s.operation)
        .await?
        .ok_or_else(Problem::not_found)?;
    Ok(Json(info))
}

// -- readRange ---------------------------------------------------------------------------------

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

/// The length of an object of a visible version, and the targets that are
/// known to have it.
async fn where_is(
    state: &AppState,
    vault: Id,
    version: Id,
    object: Id,
) -> Result<(u64, Vec<String>)> {
    let (length, holders): (i64, Vec<String>) = sqlx::query_as(
        "SELECT c.length, ARRAY(SELECT target_id FROM replicas r WHERE r.key = $4) \
         FROM receipts c JOIN manifests m ON m.session_id = c.session_id \
         WHERE c.object_id = $3 AND m.vault_id = $1 AND m.version_id = $2 AND m.visible LIMIT 1",
    )
    .bind(vault.0.as_slice())
    .bind(version.0.as_slice())
    .bind(object.0.as_slice())
    .bind(layout::object_key(&vault, &object))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(Problem::not_found)?;
    Ok((length as u64, holders))
}

/// Reads from the first target in the configuration that is known to have the
/// object, and else from any other.
async fn read_held(
    state: &AppState,
    vault: &Id,
    key: &str,
    length: u64,
    range: std::ops::Range<u64>,
    holders: &[String],
    pin: Option<&str>,
) -> Result<Bytes> {
    let holder = state
        .targets
        .iter()
        .find(|t| holders.iter().any(|h| h == t.target_id()));
    let first = holder
        .unwrap_or(state.primary())
        .range_read(key, range.clone(), pin)
        .await;
    match first {
        Ok(b) if b.len() as u64 == range.end - range.start => Ok(b),
        // It is away, lost the object or holds a damaged one.
        _ => read_elsewhere(state, vault, key, length, range).await,
    }
}

/// A whole object of a visible version, for a caller that was allowed it.
pub(crate) async fn whole_object(
    state: &AppState,
    vault: Id,
    version: Id,
    object: Id,
) -> Result<Response> {
    let (length, holders) = where_is(state, vault, version, object).await?;
    let share = share(state, length).await?;
    let key = layout::object_key(&vault, &object);
    let bytes = read_held(state, &vault, &key, length, 0..length, &holders, None).await?;
    Response::builder()
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(body_within(bytes, share))
        .map_err(|e| Problem::internal(e.to_string()))
}

pub async fn read_range(
    State(state): State<SharedState>,
    Path((vault, object)): Path<(String, String)>,
    Query(q): Query<wire::ReadQuery>,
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
    // Only objects of a visible version are readable. The database knows the
    // length, so the storage is asked once, for the bytes.
    let (length, holders) = where_is(&state, vault, version, object).await?;
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (start, end, partial) = match range {
        None => (0, length, false),
        Some(r) => match parse_range(r, length) {
            Some((s, e)) => (s, e, true),
            None => {
                let mut resp = Problem::new(
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    "invalidRange",
                    "the range is outside the object",
                )
                .into_response();
                if let Ok(v) = format!("bytes */{length}").parse() {
                    resp.headers_mut().insert(header::CONTENT_RANGE, v);
                }
                return Ok(resp);
            }
        },
    };
    let share = share(&state, end - start).await?;
    let key = layout::object_key(&vault, &object);
    let bytes = if let Some(n) = q.replica {
        read_replica(&state, &vault, &key, length, start..end, n).await?
    } else {
        let range = start..end;
        read_held(
            &state,
            &vault,
            &key,
            length,
            range,
            &holders,
            q.pin.as_deref(),
        )
        .await?
    };
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, bytes.len());
    builder = if partial {
        builder.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{length}", end - 1),
        )
    } else {
        builder.status(StatusCode::OK)
    };
    builder
        .body(body_within(bytes, share))
        .map_err(|e| Problem::internal(e.to_string()))
}

/// Whether a target that lacks an object shows that it is the one it should
/// be: by other objects of the vault, or by its records where a target need
/// not have any object.
async fn shows(
    state: &AppState,
    target: &dyn crate::storage::StorageAdapter,
    vault: &Id,
) -> std::result::Result<bool, StorageError> {
    if state.places() {
        let there = target.stat(&layout::bootstrap_key(vault)).await?;
        return Ok(there.is_some());
    }
    let folder = format!("{}{}/", layout::OBJECTS_PREFIX, vault.hex());
    Ok(!target.list_for_recovery(&folder, None, 1).await?.is_empty())
}

/// Reads a range from the target `n` of those that hold the object, for a
/// client that got damaged bytes from the one before. Past the last holder
/// nothing matches, unless a target did not say whether it is one.
async fn read_replica(
    state: &AppState,
    vault: &Id,
    key: &str,
    length: u64,
    range: std::ops::Range<u64>,
    n: usize,
) -> Result<Bytes> {
    let mut left = n;
    let mut away = None;
    for target in &state.targets {
        match target.stat(key).await {
            // One of another length is damaged, and never what is asked for.
            Ok(Some(stat)) if stat.length == length => {
                if left == 0 {
                    return target
                        .range_read(key, range, None)
                        .await
                        .map_err(storage_problem);
                }
                left -= 1;
            }
            Ok(Some(_)) => {}
            // A root that shows nothing of the vault is not mounted, and may
            // hold the good copy.
            Ok(None) => match shows(state, target.as_ref(), vault).await {
                Ok(true) => {}
                Ok(false) => {
                    away.get_or_insert(StorageError::Failed(format!(
                        "{} shows no object of this vault",
                        target.target_id()
                    )));
                }
                Err(e) => {
                    away.get_or_insert(e);
                }
            },
            Err(e) => {
                away.get_or_insert(e);
            }
        }
    }
    Err(away.map_or_else(Problem::not_found, storage_problem))
}

/// Reads a range after the primary did not give it: from the first target
/// that has the whole object, the primary once more before the replicas.
/// The object counts as missing only when every target answered and still
/// shows other objects of the vault: a disk that is not mounted is a target
/// that is away, and the client waits for it.
async fn read_elsewhere(
    state: &AppState,
    vault: &Id,
    key: &str,
    length: u64,
    range: std::ops::Range<u64>,
) -> Result<Bytes> {
    let mut away = None;
    for target in &state.targets {
        match target.stat(key).await {
            Ok(Some(stat)) if stat.length == length => {
                match target.range_read(key, range.clone(), None).await {
                    Ok(bytes) => return Ok(bytes),
                    Err(e) => {
                        away.get_or_insert(e);
                    }
                }
            }
            Ok(Some(stat)) => {
                let what = format!("{key} has {} bytes instead of {length}", stat.length);
                away.get_or_insert(StorageError::Damaged(what));
            }
            Ok(None) => match shows(state, target.as_ref(), vault).await {
                Ok(true) => {}
                Ok(false) => {
                    away.get_or_insert(StorageError::Failed(format!(
                        "{} shows no object of this vault",
                        target.target_id()
                    )));
                }
                Err(e) => {
                    away.get_or_insert(e);
                }
            },
            Err(e) => {
                away.get_or_insert(e);
            }
        }
    }
    Err(match away {
        Some(e) => storage_problem(e),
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

/// A small whole record from the first target that has its exact bytes, the
/// primary first. None when every target answered and none has them.
pub(crate) async fn read_whole(
    state: &AppState,
    key: &str,
    digest: &Digest,
) -> Result<Option<Bytes>> {
    let mut away = None;
    for target in &state.targets {
        match target.read(key, crate::replicate::RECORD_LIMIT).await {
            Ok(Some(b)) if Digest::of(&b) == *digest => return Ok(Some(b)),
            Ok(_) | Err(StorageError::Conflict(_) | StorageError::Damaged(_)) => {}
            Err(e) => {
                away.get_or_insert(e);
            }
        }
    }
    away.map_or(Ok(None), |e| Err(storage_problem(e)))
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
