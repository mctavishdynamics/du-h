//! The notes between owner devices and headless workers: the latest order of
//! each worker and its latest report. The service relays them and can read
//! neither. It takes an order from a device that holds manage and a report
//! from the worker itself, and never one with a lower number, so that notes
//! that cross do not undo each other. Workers and owners check all of it
//! again.

use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::Json;
use drive_archive::model::caps;
use drive_protocol as wire;
use drive_protocol::worker::{Kind, Note, NOTE_BYTES};
use sqlx::Row;

use crate::jobs::vault_auth;
use crate::problem::{Problem, Result};
use crate::{parse_id, SharedState};

fn unprocessable(code: &'static str, message: &str) -> Problem {
    Problem::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

/// `PUT /vaults/{vault}/workers/{device}/{order|report}`.
pub async fn put_note(
    State(state): State<SharedState>,
    Path((vault, worker, kind)): Path<(String, String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode> {
    let (vault, worker) = (parse_id(&vault)?, parse_id(&worker)?);
    let (kind, need) = match kind.as_str() {
        "order" => (Kind::Order, caps::MANAGE),
        "report" => (Kind::Report, caps::DERIVE),
        _ => return Err(Problem::not_found()),
    };
    let (index, who) = vault_auth(&state, vault, &headers, &method, &uri, &body, need).await?;
    let req: wire::SignedNote = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    if req.note.len() > NOTE_BYTES {
        return Err(Problem::bad_request("the note is too large"));
    }
    let note = Note::decode(&req.note)
        .map_err(|e| Problem::bad_request(format!("the note: {}", e.message)))?;
    if note.vault != vault
        || note.worker != worker
        || note.signer != who.device
        || (kind == Kind::Report && worker != who.device)
        || note.number > i64::MAX as u64
    {
        return Err(unprocessable(
            "bindingMismatch",
            "the note names another vault, worker or signer",
        ));
    }
    let now = crate::now();
    if !index
        .device_keys(who.device, need, now)
        .iter()
        .any(|k| Note::verify(kind, &req.note, &req.signature, k).is_ok())
    {
        return Err(unprocessable(
            "signatureInvalid",
            "the note is not signed by the device that sent it",
        ));
    }
    if index.device_keys(worker, caps::DERIVE, now).is_empty() {
        return Err(unprocessable(
            "bindingMismatch",
            "the device is no worker of this vault",
        ));
    }
    let done = sqlx::query(
        "INSERT INTO worker_notes (vault_id, device_id, kind, number, note, signature) \
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (vault_id, device_id, kind) DO UPDATE SET \
           number = excluded.number, note = excluded.note, signature = excluded.signature, \
           stored_at = now() \
         WHERE worker_notes.number < excluded.number",
    )
    .bind(vault.0.as_slice())
    .bind(worker.0.as_slice())
    .bind(if kind == Kind::Order {
        "order"
    } else {
        "report"
    })
    .bind(note.number as i64)
    .bind(&req.note)
    .bind(&req.signature)
    .execute(&state.db)
    .await?;
    if done.rows_affected() == 0 {
        return Err(Problem::conflict(
            "noteStale",
            "a newer note of this worker is stored",
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /vaults/{vault}/workers`: the notes of the devices that hold derive.
pub async fn list(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Workers>> {
    let vault = parse_id(&vault)?;
    let (index, who) = vault_auth(&state, vault, &headers, &method, &uri, &[], caps::READ).await?;
    // A worker is a computer of the owner. A person of a shared folder who
    // gives it no orders learns nothing of it, not even that there is one.
    if who.member.is_some_and(|m| m.caps & caps::MANAGE == 0) {
        return Ok(Json(wire::Workers {
            workers: Vec::new(),
        }));
    }
    let rows = sqlx::query(
        "SELECT device_id, kind, note, signature FROM worker_notes WHERE vault_id = $1 \
         ORDER BY device_id",
    )
    .bind(vault.0.as_slice())
    .fetch_all(&state.db)
    .await?;
    let now = crate::now();
    let mut workers: Vec<wire::Worker> = Vec::new();
    for r in rows {
        let device = drive_archive::Id::from_slice(&r.get::<Vec<u8>, _>(0))
            .map_err(|e| Problem::internal(e.message))?;
        if index.device_keys(device, caps::DERIVE, now).is_empty() {
            continue;
        }
        if workers.last().is_none_or(|w| w.device_id != device.hex()) {
            workers.push(wire::Worker {
                device_id: device.hex(),
                order: None,
                report: None,
            });
        }
        let w = workers.last_mut().expect("pushed");
        let note = Some(wire::SignedNote {
            note: r.get(2),
            signature: r.get(3),
        });
        match r.get::<String, _>(1).as_str() {
            "order" => w.order = note,
            _ => w.report = note,
        }
    }
    Ok(Json(wire::Workers { workers }))
}
