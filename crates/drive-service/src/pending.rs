//! The provisional previews of uploads that are not finished. Each belongs to
//! one open upload session and lies in the database, never among the sidecars
//! of versions. The database drops it in the moment in which the session is
//! not open any more, whatever ended it (schema step 17).

use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::Json;
use drive_archive::model::{caps, Sidecar, UPLOAD_PREVIEW};
use drive_protocol as wire;

use crate::jobs::vault_auth;
use crate::problem::{Problem, Result};
use crate::transfer::{fenced, session_request, still_open};
use crate::{parse_id, SharedState};

/// How many previews one answer holds, the newest first.
const LISTED: i64 = 50;

fn unprocessable(code: &'static str, message: &str) -> Problem {
    Problem::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

/// `PUT /uploads/{session}/preview`, from the device that uploads.
pub async fn put(
    State(state): State<SharedState>,
    Path(session): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode> {
    let s = session_request(&state, parse_id(&session)?, &method, &uri, &headers, &body).await?;
    crate::accounts::may_store(&state, s.vault, &headers).await?;
    fenced(&s)?;
    let req: wire::SidecarBytes = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    if req.record.len() > wire::PENDING_BYTES {
        return Err(Problem::bad_request("the preview is too large"));
    }
    let opened = Sidecar::open(&req.record)
        .map_err(|e| unprocessable("signatureInvalid", &format!("a sidecar: {}", e.message)))?;
    let p = &opened.sidecar;
    if p.vault_id != s.vault
        || p.signer_device != s.device
        || !p.provisional
        || (p.recipe.as_str(), p.role.as_str()) != (UPLOAD_PREVIEW, UPLOAD_PREVIEW)
        || p.source_manifest != Sidecar::pending_binding(s.operation)
    {
        return Err(unprocessable(
            "bindingMismatch",
            "the preview is not the provisional one of this upload",
        ));
    }
    let index = crate::transfer::vault_index(&state, s.vault).await?;
    let need = caps::READ | caps::DERIVE | caps::CONTRIBUTE;
    if !index
        .device_keys(s.device, need, crate::now())
        .contains(&opened.signer_key)
    {
        return Err(Problem::new(
            StatusCode::FORBIDDEN,
            "grantDenied",
            "the signer of the preview holds no derive grant",
        ));
    }
    let mut tx = state.db.begin().await?;
    // A cancel waits for this, or this sees the cancel.
    still_open(&mut tx, &s).await?;
    sqlx::query(
        "INSERT INTO pending_previews (session_id, vault_id, record) VALUES ($1, $2, $3) \
         ON CONFLICT (session_id) DO UPDATE SET record = excluded.record, stored_at = now()",
    )
    .bind(s.id.0.as_slice())
    .bind(s.vault.0.as_slice())
    .bind(&req.record)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /uploads/{session}/preview`: the upload failed on its device.
pub async fn discard(
    State(state): State<SharedState>,
    Path(session): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode> {
    let s = session_request(&state, parse_id(&session)?, &method, &uri, &headers, &body).await?;
    sqlx::query("DELETE FROM pending_previews WHERE session_id = $1")
        .bind(s.id.0.as_slice())
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /vaults/{vault}/pending-previews`.
pub async fn list(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Sidecars>> {
    let vault = parse_id(&vault)?;
    vault_auth(&state, vault, &headers, &method, &uri, &[], caps::READ).await?;
    let records: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT p.record FROM pending_previews p JOIN upload_sessions s USING (session_id) \
         WHERE p.vault_id = $1 AND s.state = 'open' ORDER BY p.stored_at DESC LIMIT $2",
    )
    .bind(vault.0.as_slice())
    .bind(LISTED)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(wire::Sidecars {
        sidecars: records
            .into_iter()
            .map(|record| wire::SidecarBytes { record })
            .collect(),
    }))
}
