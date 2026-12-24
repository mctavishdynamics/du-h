//! The device protocol: the relay of pairing requests and decisions, the
//! envelopes of current grants and the device list. The service never
//! decides a pairing; it only relays the decision of an owner device and
//! checks, as a second line, that the signed grant names the keys of the
//! request.

use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use drive_archive::model::caps;
use drive_archive::Id;
use drive_protocol as wire;
use sqlx::Row;

use crate::auth::DeviceClaim;
use crate::problem::{Problem, Result};
use crate::vaults::{authorize, index_of, VaultIndex};
use crate::{parse_id, path_and_query, AppState, SharedState};

fn parse_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| Problem::bad_request(format!("the body: {e}")))
}

fn key32(text: &str) -> Result<[u8; 32]> {
    hex::decode(text)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| Problem::bad_request("a key is not 32 bytes of hex"))
}

/// The largest envelope: the keys of several hundred access epochs.
const ENVELOPE_BYTES: usize = 64 * 1024;

fn sealed_envelope(bytes: &[u8]) -> Result<()> {
    if bytes.len() > ENVELOPE_BYTES || !bytes.starts_with(b"age-encryption.org/v1\n") {
        return Err(Problem::bad_request("the envelope is not an age envelope"));
    }
    Ok(())
}

async fn vault_index(state: &AppState, vault: Id) -> Result<VaultIndex> {
    let slot = state.vaults.slot(vault);
    let mut slot = slot.lock().await;
    index_of(state, &mut slot, vault).await
}

// -- createPairing ------------------------------------------------------------------

pub async fn create_pairing(
    State(state): State<SharedState>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse> {
    let account = state.oidc.account(&headers).await?;
    let req: wire::CreatePairing = parse_json(&body)?;
    let device = parse_id(&req.device_id)?;
    let signing_key = key32(&req.signing_key)?;
    drive_archive::crypto::Recipient::parse(&req.unwrap_recipient)
        .map_err(|_| Problem::bad_request("the unwrap recipient does not parse"))?;
    if req.capabilities == 0 || req.capabilities & !caps::ALL != 0 {
        return Err(Problem::bad_request(
            "the requested capabilities are not valid",
        ));
    }
    if req.platform.len() > 64 {
        return Err(Problem::bad_request("the platform name is too long"));
    }
    // The new device proves that it holds the signing key of its request.
    let claim = DeviceClaim::from_headers(&headers)?;
    if claim.device != device {
        return Err(Problem::unauthorized(
            "the request is signed for another device",
        ));
    }
    claim
        .verify(
            &state.db,
            &signing_key,
            &method,
            &path_and_query(&uri),
            &body,
            crate::now(),
            state.limits.signature_skew_seconds,
        )
        .await?;

    let vault = match &req.vault_id {
        Some(v) => parse_id(v)?,
        None => {
            let rows = sqlx::query("SELECT vault_id FROM vaults WHERE account = $1 AND NOT shared")
                .bind(&account.key)
                .fetch_all(&state.db)
                .await?;
            if rows.is_empty() {
                return Err(Problem::bad_request(
                    "this account has no vault yet; create one first",
                ));
            }
            if rows.len() > 1 {
                return Err(Problem::bad_request(
                    "this account has several vaults; name the vault",
                ));
            }
            parse_id(&hex::encode(rows[0].get::<Vec<u8>, _>(0)))?
        }
    };
    let Some(row) = sqlx::query("SELECT account, bootstrap FROM vaults WHERE vault_id = $1")
        .bind(vault.0.as_slice())
        .fetch_optional(&state.db)
        .await?
    else {
        return Err(Problem::not_found());
    };
    let owner: String = row.get(0);
    let member = crate::members::standing(&state, vault, &owner, &account).await?;
    if member
        .as_ref()
        .is_some_and(|m| req.capabilities & !m.caps != 0)
    {
        return Err(Problem::new(
            StatusCode::FORBIDDEN,
            "grantDenied",
            "the request asks for more than the role of this person",
        ));
    }
    let bootstrap: Vec<u8> = row.get(1);
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pairings WHERE vault_id = $1 AND state = 'pending' AND expires_at > now()",
    )
    .bind(vault.0.as_slice())
    .fetch_one(&state.db)
    .await?;
    if pending as u64 >= state.limits.pending_pairings {
        return Err(Problem::new(
            StatusCode::TOO_MANY_REQUESTS,
            "tooManyPairings",
            "the vault has too many pending pairing requests",
        )
        .retry(60));
    }
    let code_version = i32::try_from(req.code_version)
        .map_err(|_| Problem::bad_request("the version of the pairing code is not valid"))?;
    let request = Id::random();
    let lifetime = state.limits.pairing_seconds;
    sqlx::query(
        "INSERT INTO pairings (request_id, vault_id, device_id, signing_key, unwrap_recipient, \
         platform, capabilities, state, expires_at, code_version, member_id) VALUES ($1, $2, $3, \
         $4, $5, $6, $7, 'pending', now() + make_interval(secs => $8), $9, $10)",
    )
    .bind(request.0.as_slice())
    .bind(vault.0.as_slice())
    .bind(device.0.as_slice())
    .bind(signing_key.as_slice())
    .bind(&req.unwrap_recipient)
    .bind(&req.platform)
    .bind(req.capabilities as i64)
    .bind(lifetime as f64)
    .bind(code_version)
    .bind(member.map(|m| m.id.0.to_vec()))
    .execute(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(wire::PairingCreated {
            request_id: request.hex(),
            vault_id: vault.hex(),
            expires_at: crate::now() + lifetime,
            bootstrap,
            code_version: req.code_version,
        }),
    ))
}

// -- getPairing and listPairings ------------------------------------------------------

const PAIRING_COLUMNS: &str = "request_id, vault_id, device_id, signing_key, unwrap_recipient, \
     platform, capabilities, CASE WHEN state = 'pending' AND expires_at <= now() THEN 'expired' \
     ELSE state END, extract(epoch FROM expires_at)::bigint, grant_id, access_epoch, envelope, \
     code_version, member_id";

fn pairing_of(row: &sqlx::postgres::PgRow, with_outcome: bool) -> wire::PairingInfo {
    let grant: Option<Vec<u8>> = row.get(9);
    let envelope: Option<Vec<u8>> = row.get(11);
    wire::PairingInfo {
        request_id: hex::encode(row.get::<Vec<u8>, _>(0)),
        vault_id: hex::encode(row.get::<Vec<u8>, _>(1)),
        device_id: hex::encode(row.get::<Vec<u8>, _>(2)),
        signing_key: hex::encode(row.get::<Vec<u8>, _>(3)),
        unwrap_recipient: row.get(4),
        platform: row.get(5),
        capabilities: row.get::<i64, _>(6) as u64,
        code_version: row.get::<i32, _>(12) as u32,
        state: row.get(7),
        expires_at: row.get::<i64, _>(8) as u64,
        grant_id: grant.filter(|_| with_outcome).map(hex::encode),
        access_epoch: row
            .get::<Option<i64>, _>(10)
            .filter(|_| with_outcome)
            .map(|e| e as u64),
        envelope: envelope
            .filter(|_| with_outcome)
            .map(|e| wire::b64::encode(&e)),
        member: row.get::<Option<Vec<u8>>, _>(13).map(hex::encode),
    }
}

pub async fn get_pairing(
    State(state): State<SharedState>,
    Path(request): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::PairingInfo>> {
    let request = parse_id(&request)?;
    let account = state.oidc.account(&headers).await?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {PAIRING_COLUMNS} FROM pairings WHERE request_id = $1"
    )))
    .bind(request.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(Problem::not_found)?;
    let info = pairing_of(&row, true);
    let vault = parse_id(&info.vault_id)?;
    let index = vault_index(&state, vault).await?;
    let member = crate::members::standing(&state, vault, &index.account, &account).await?;
    let claim = DeviceClaim::from_headers(&headers)?;
    let of_asker = info.member == member.map(|m| m.id.hex());
    if claim.device.hex() == info.device_id && of_asker {
        // The new device, with the key of its request, learns the outcome.
        claim
            .verify(
                &state.db,
                &key32(&info.signing_key)?,
                &method,
                &path_and_query(&uri),
                &[],
                crate::now(),
                state.limits.signature_skew_seconds,
            )
            .await?;
        return Ok(Json(info));
    }
    // An owner device sees the request, never the envelope.
    authorize(
        &state,
        &index,
        &headers,
        &method,
        &path_and_query(&uri),
        &[],
        caps::MANAGE,
    )
    .await?;
    Ok(Json(pairing_of(&row, false)))
}

pub async fn list_pairings(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Pairings>> {
    let vault = parse_id(&vault)?;
    let index = vault_index(&state, vault).await?;
    authorize(
        &state,
        &index,
        &headers,
        &method,
        &path_and_query(&uri),
        &[],
        caps::MANAGE,
    )
    .await?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {PAIRING_COLUMNS} FROM pairings WHERE vault_id = $1 AND state = 'pending' \
         AND expires_at > now() ORDER BY expires_at"
    )))
    .bind(vault.0.as_slice())
    .fetch_all(&state.db)
    .await?;
    Ok(Json(wire::Pairings {
        pairings: rows.iter().map(|r| pairing_of(r, false)).collect(),
    }))
}

// -- decidePairing ------------------------------------------------------------------------

pub async fn decide_pairing(
    State(state): State<SharedState>,
    Path(request): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::PairingDecided>> {
    let request = parse_id(&request)?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {PAIRING_COLUMNS} FROM pairings WHERE request_id = $1"
    )))
    .bind(request.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(Problem::not_found)?;
    let info = pairing_of(&row, false);
    let vault = parse_id(&info.vault_id)?;
    let slot = state.vaults.slot(vault);
    let mut slot = slot.lock().await;
    let index = index_of(&state, &mut slot, vault).await?;
    let req: wire::DecidePairing = parse_json(&body)?;
    if req.decision == "withdraw" {
        // The device that asked gives up, with the key of its request.
        let account = state.oidc.account(&headers).await?;
        let member = crate::members::standing(&state, vault, &index.account, &account).await?;
        let claim = DeviceClaim::from_headers(&headers)?;
        if info.member != member.map(|m| m.id.hex()) || claim.device.hex() != info.device_id {
            return Err(Problem::not_found());
        }
        claim
            .verify(
                &state.db,
                &key32(&info.signing_key)?,
                &method,
                &path_and_query(&uri),
                &body,
                crate::now(),
                state.limits.signature_skew_seconds,
            )
            .await?;
    } else {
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
    }
    match info.state.as_str() {
        "pending" => {}
        "expired" => {
            return Err(Problem::new(
                StatusCode::GONE,
                "expired",
                "the pairing request expired",
            ))
        }
        _ => {
            return Err(Problem::conflict(
                "alreadyDecided",
                "the pairing request was decided before",
            ))
        }
    }
    let (new_state, grant, epoch, envelope) = match req.decision.as_str() {
        "reject" | "withdraw" => ("rejected", None, None, None),
        "approve" => {
            let grant_id = parse_id(
                req.grant_id
                    .as_deref()
                    .ok_or_else(|| Problem::bad_request("an approval names its grant"))?,
            )?;
            let envelope = drive_protocol::b64::decode(
                req.envelope
                    .as_deref()
                    .ok_or_else(|| Problem::bad_request("an approval carries the envelope"))?,
            )
            .map_err(Problem::bad_request)?;
            sealed_envelope(&envelope)?;
            // The second line: an accepted revision records this grant
            // for exactly the keys of the request.
            let g = index
                .authority
                .grants
                .get(&grant_id)
                .filter(|g| g.revoked_at.is_none())
                .ok_or_else(|| {
                    Problem::new(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "bindingMismatch",
                        "no accepted revision records this grant",
                    )
                })?;
            let grant = &g.grant;
            if grant.device_id.hex() != info.device_id
                || hex::encode(grant.device_signing_key) != info.signing_key
                || grant.device_unwrap_recipient != info.unwrap_recipient
                || grant.capabilities & !(info.capabilities) != 0
            {
                return Err(Problem::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "bindingMismatch",
                    "the grant does not name the keys and capabilities of the request",
                ));
            }
            (
                "approved",
                Some(grant_id),
                Some(grant.access_epoch),
                Some(envelope),
            )
        }
        _ => {
            return Err(Problem::bad_request(
                "the decision is approve, reject or withdraw",
            ))
        }
    };
    // A request is consumed once.
    let done = sqlx::query(
        "UPDATE pairings SET state = $2, decided_at = now(), grant_id = $3, access_epoch = $4, \
         envelope = $5 WHERE request_id = $1 AND state = 'pending' AND expires_at > now()",
    )
    .bind(request.0.as_slice())
    .bind(new_state)
    .bind(grant.map(|g| g.0.to_vec()))
    .bind(epoch.map(|e| e as i64))
    .bind(envelope)
    .execute(&state.db)
    .await?
    .rows_affected();
    if done != 1 {
        return Err(Problem::conflict(
            "alreadyDecided",
            "the pairing request was decided or expired meanwhile",
        ));
    }
    Ok(Json(wire::PairingDecided {
        state: new_state.into(),
    }))
}

// -- getEnvelopes and listDevices ------------------------------------------------------------

pub async fn get_envelopes(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Envelopes>> {
    let vault = parse_id(&vault)?;
    let index = vault_index(&state, vault).await?;
    let who = authorize(
        &state,
        &index,
        &headers,
        &method,
        &path_and_query(&uri),
        &[],
        caps::READ,
    )
    .await?;
    let held: Vec<Vec<u8>> = index
        .authority
        .grants
        .values()
        .filter(|g| g.grant.device_id == who.device && g.revoked_at.is_none())
        .map(|g| g.grant.grant_id.0.to_vec())
        .collect();
    let rows = sqlx::query(
        "SELECT grant_id, access_epoch, envelope FROM pairings WHERE vault_id = $1 \
         AND device_id = $2 AND state = 'approved' \
         UNION ALL SELECT grant_id, access_epoch, envelope FROM device_envelopes \
         WHERE vault_id = $1 AND grant_id = ANY($3)",
    )
    .bind(vault.0.as_slice())
    .bind(who.device.0.as_slice())
    .bind(&held)
    .fetch_all(&state.db)
    .await?;
    let mut envelopes = Vec::new();
    for row in rows {
        let grant =
            Id::from_slice(&row.get::<Vec<u8>, _>(0)).map_err(|e| Problem::internal(e.message))?;
        let current = index
            .authority
            .grants
            .get(&grant)
            .is_some_and(|g| g.revoked_at.is_none());
        if current {
            envelopes.push(wire::DeviceEnvelope {
                grant_id: grant.hex(),
                access_epoch: row.get::<i64, _>(1) as u64,
                envelope: row.get(2),
            });
        }
    }
    Ok(Json(wire::Envelopes { envelopes }))
}

/// The most envelopes that a grant keeps of one access epoch. Only failed
/// attempts make more than one.
const KEPT_ENVELOPES: i64 = 8;

/// Stores the envelopes that an owner device made for current grants.
pub async fn put_envelopes(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::EnvelopesStored>> {
    let vault = parse_id(&vault)?;
    let index = vault_index(&state, vault).await?;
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
    let req: wire::Envelopes = parse_json(&body)?;
    let mut tx = state.db.begin().await?;
    for e in &req.envelopes {
        let grant = parse_id(&e.grant_id)?;
        sealed_envelope(&e.envelope)?;
        let current = index
            .authority
            .grants
            .get(&grant)
            .is_some_and(|g| g.revoked_at.is_none());
        if !current {
            return Err(Problem::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "bindingMismatch",
                "an envelope is for a grant that is not current",
            ));
        }
        sqlx::query(
            "INSERT INTO device_envelopes (vault_id, grant_id, access_epoch, digest, envelope) \
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
        )
        .bind(vault.0.as_slice())
        .bind(grant.0.as_slice())
        .bind(e.access_epoch as i64)
        .bind(drive_archive::Digest::of(&e.envelope).0.as_slice())
        .bind(&e.envelope)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM device_envelopes WHERE vault_id = $1 AND grant_id = $2 AND digest IN \
             (SELECT digest FROM device_envelopes WHERE vault_id = $1 AND grant_id = $2 \
              AND access_epoch = $3 ORDER BY stored_at DESC OFFSET $4)",
        )
        .bind(vault.0.as_slice())
        .bind(grant.0.as_slice())
        .bind(e.access_epoch as i64)
        .bind(KEPT_ENVELOPES)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(wire::EnvelopesStored {
        stored: req.envelopes.len() as u64,
    }))
}

pub async fn list_devices(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Devices>> {
    let vault = parse_id(&vault)?;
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
    let seen = sqlx::query(
        "SELECT device_id, extract(epoch FROM last_seen)::bigint FROM devices_seen WHERE vault_id = $1",
    )
    .bind(vault.0.as_slice())
    .fetch_all(&state.db)
    .await?;
    // The approval of a device holds the keys up to the epoch of its grant.
    let epoch = index.authority.access_epoch.unwrap_or(0);
    let sent: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT DISTINCT grant_id FROM device_envelopes WHERE vault_id = $1 AND access_epoch = $2",
    )
    .bind(vault.0.as_slice())
    .bind(epoch as i64)
    .fetch_all(&state.db)
    .await?;
    let last = |d: Id| {
        seen.iter()
            .find(|r| r.get::<Vec<u8>, _>(0) == d.0)
            .map(|r| r.get::<i64, _>(1) as u64)
    };
    let devices = index
        .authority
        .grants
        .values()
        .map(|g| wire::DeviceInfo {
            device_id: g.grant.device_id.hex(),
            grant_id: g.grant.grant_id.hex(),
            scope_id: g.grant.scope_id.hex(),
            capabilities: g.grant.capabilities,
            access_epoch: g.grant.access_epoch,
            state: if g.revoked_at.is_some() {
                "revoked"
            } else {
                "current"
            }
            .into(),
            label: g.grant.label.clone(),
            last_seen: last(g.grant.device_id),
            lacks_keys: g.revoked_at.is_none()
                && g.grant.access_epoch < epoch
                && !sent.iter().any(|s| s[..] == g.grant.grant_id.0),
        })
        .collect();
    Ok(Json(wire::Devices { devices }))
}
