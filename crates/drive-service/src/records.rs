//! putRecord: the snapshots and head checkpoints of owner devices. The
//! service checks what it can with public keys: the record type, the
//! signature, a signer that holds manage, and the visible revision that the
//! record names. It never writes or changes a snapshot; it stores the exact
//! bytes in every recovery root, checked by a read back, and the replicator
//! copies them to the other targets.

use axum::body::Bytes as BodyBytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::Json;
use bytes::Bytes;
use drive_archive::model::{caps, Checkpoint, Snapshot};
use drive_archive::record::{self, RecordType};
use drive_archive::{layout, Digest, Id};
use drive_protocol as wire;
use sqlx::Row;

use crate::problem::{Problem, Result};
use crate::storage::verify_read_back;
use crate::vaults::{authorize, index_of};
use crate::{parse_id, path_and_query, SharedState};

fn refused(code: &'static str, message: impl Into<String>) -> Problem {
    Problem::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

pub async fn put_record(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<(StatusCode, Json<wire::RecordStored>)> {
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
        caps::MANAGE,
    )
    .await?;
    let req: wire::PutRecord = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    let frame = record::parse(&req.record)
        .map_err(|e| refused("signatureInvalid", format!("the record: {}", e.message)))?;
    let (kind, number, revision_digest, signer_device, signer_key) = match frame.record_type {
        RecordType::Snapshot => {
            let s = Snapshot::open(&req.record)
                .map_err(|e| refused("signatureInvalid", format!("the snapshot: {}", e.message)))?;
            (
                "snapshot",
                s.snapshot.number,
                s.snapshot.revision_digest,
                s.snapshot.signer_device,
                s.signer_key,
            )
        }
        RecordType::Checkpoint => {
            let c = Checkpoint::open(&req.record).map_err(|e| {
                refused("signatureInvalid", format!("the checkpoint: {}", e.message))
            })?;
            (
                "checkpoint",
                c.checkpoint.number,
                c.checkpoint.digest,
                c.checkpoint.signer_device,
                c.signer_key,
            )
        }
        other => {
            return Err(refused(
                "bindingMismatch",
                format!("a {} record is not published this way", other.name()),
            ))
        }
    };
    let vault_of = match frame.record_type {
        RecordType::Snapshot => Snapshot::open(&req.record).map(|s| s.snapshot.vault_id),
        _ => Checkpoint::open(&req.record).map(|c| c.checkpoint.vault_id),
    }
    .map_err(|e| refused("signatureInvalid", e.message))?;
    if vault_of != vault {
        return Err(refused("bindingMismatch", "the record names another vault"));
    }
    // The signer is the device of the request, with a key that holds manage.
    if signer_device != who.device
        || !index
            .device_keys(who.device, caps::MANAGE, crate::now())
            .contains(&signer_key)
    {
        return Err(Problem::new(
            StatusCode::FORBIDDEN,
            "grantDenied",
            "only the owner device that signed the record publishes it",
        ));
    }
    let known: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT digest FROM revisions WHERE vault_id = $1 AND number = $2 AND state = 'visible'",
    )
    .bind(vault.0.as_slice())
    .bind(number as i64)
    .fetch_optional(&state.db)
    .await?;
    if known.as_deref() != Some(revision_digest.0.as_slice()) {
        return Err(refused(
            "bindingMismatch",
            format!("revision {number} with this digest is not visible"),
        ));
    }
    let digest = Digest::of(&req.record);
    // A repeat returns the stored record.
    let key = match sqlx::query(
        "SELECT record_key FROM extra_records WHERE vault_id = $1 AND digest = $2",
    )
    .bind(vault.0.as_slice())
    .bind(digest.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    {
        Some(row) => row.get::<String, _>(0),
        None => {
            let key = layout::new_record_key(&vault);
            sqlx::query(
                "INSERT INTO extra_records (vault_id, digest, kind, number, record_key, bytes, signer_device) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(vault.0.as_slice())
            .bind(digest.0.as_slice())
            .bind(kind)
            .bind(number as i64)
            .bind(&key)
            .bind(&req.record)
            .bind(who.device.0.as_slice())
            .execute(&state.db)
            .await?;
            key
        }
    };
    for target in &state.roots {
        target
            .write_new(&key, Bytes::from(req.record.clone()))
            .await
            .map_err(|e| Problem::unavailable("targetUnavailable", e.to_string(), 5))?;
        if !verify_read_back(target.as_ref(), &key, req.record.len() as u64, &digest)
            .await
            .map_err(|e| Problem::unavailable("targetUnavailable", e.to_string(), 5))?
        {
            return Err(Problem::unavailable(
                "targetUnavailable",
                "the stored record did not read back as sent",
                5,
            ));
        }
    }
    state.replicate_notify.notify_one();
    Ok((
        StatusCode::CREATED,
        Json(wire::RecordStored {
            digest: digest.hex(),
            key,
            kind: kind.into(),
            number,
        }),
    ))
}

/// The extra records whose revision a target covers but that it does not
/// hold yet, for the replicator.
pub async fn pending_for(
    state: &crate::AppState,
    vault: Id,
    target: &str,
    covered: i64,
) -> std::result::Result<Vec<(String, Vec<u8>, Digest)>, String> {
    let rows = sqlx::query(
        "SELECT record_key, bytes, digest FROM extra_records e WHERE vault_id = $1 AND number <= $3 \
         AND NOT EXISTS (SELECT 1 FROM replicas x WHERE x.target_id = $2 AND x.key = e.record_key) \
         ORDER BY number, record_key",
    )
    .bind(vault.0.as_slice())
    .bind(target)
    .bind(covered)
    .fetch_all(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    rows.iter()
        .map(|r| {
            Ok((
                r.get(0),
                r.get(1),
                Digest::from_slice(&r.get::<Vec<u8>, _>(2)).map_err(|e| e.message)?,
            ))
        })
        .collect()
}
