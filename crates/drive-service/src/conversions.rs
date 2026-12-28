//! The way between a client and the converter of this deployment, which
//! makes a smaller stream of one video for a person who allowed it. The
//! service checks who asks and for which version, and passes sealed bytes
//! on: it can open neither the grant nor the pieces. The converter reads the
//! encrypted objects of that version through a ticket that ends with the
//! conversion.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use drive_archive::model::caps;
use drive_archive::{Digest, Id};
use drive_protocol as wire;
use drive_protocol::conversion::{GRANT_BYTES, PIECE_BYTES};

use crate::jobs::vault_auth;
use crate::problem::{Problem, Result};
use crate::{parse_id, AppState, SharedState};

struct Running {
    vault: Id,
    version: Id,
    device: Id,
    manifest: Digest,
    ticket: String,
    /// When the client last asked for something.
    last: Instant,
}

/// The converter forgets a conversion sooner than this; its ticket never
/// outlives it by much, also when nobody ended it.
const TICKET: Duration = Duration::from_secs(5 * 60);

/// The converter of a deployment that has one.
pub struct Converter {
    url: String,
    http: reqwest::Client,
    running: Mutex<HashMap<String, Running>>,
}

impl Converter {
    pub fn new(url: &str) -> std::result::Result<Self, String> {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err("the address of the converter is no address".into());
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(90))
            .no_proxy()
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            url: url.trim_end_matches('/').into(),
            http,
            running: Mutex::default(),
        })
    }

    async fn ask(&self, r: reqwest::RequestBuilder, most: usize) -> Result<(u16, Bytes)> {
        let away = |_| no_converter();
        let answer = r.send().await.map_err(away)?;
        let status = answer.status().as_u16();
        if answer.content_length().is_none_or(|n| n > most as u64) {
            return Err(no_converter());
        }
        Ok((status, answer.bytes().await.map_err(away)?))
    }

    fn forget(&self, id: &str) {
        self.running.lock().expect("conversions").remove(id);
    }

    /// The vault, version and manifest that a ticket opens the way to.
    fn at(&self, ticket: &str) -> Option<(Id, Id, Digest)> {
        let running = self.running.lock().expect("conversions");
        let r = running
            .values()
            .find(|r| r.ticket == ticket && r.last.elapsed() < TICKET)?;
        Some((r.vault, r.version, r.manifest))
    }
}

fn no_converter() -> Problem {
    Problem::new(
        StatusCode::NOT_FOUND,
        "noConverter",
        "this server converts no videos",
    )
}

fn converter(state: &SharedState) -> Result<&Converter> {
    state.converter.as_ref().ok_or_else(no_converter)
}

/// `GET /vaults/{vault}/conversions`: the key of the converter.
pub async fn describe(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::ConverterInfo>> {
    let vault = parse_id(&vault)?;
    vault_auth(&state, vault, &headers, &method, &uri, &[], caps::READ).await?;
    let c = converter(&state)?;
    let ask = c
        .http
        .get(format!("{}/key", c.url))
        .timeout(Duration::from_secs(5));
    let (status, body) = c.ask(ask, 1 << 10).await?;
    let public_key = String::from_utf8(body.to_vec()).map_err(|_| no_converter())?;
    if status != 200 {
        return Err(no_converter());
    }
    Ok(Json(wire::ConverterInfo { public_key }))
}

/// The digest of the manifest of a visible version.
pub(crate) async fn manifest_of(state: &AppState, vault: Id, version: Id) -> Result<Digest> {
    let manifest: Vec<u8> = sqlx::query_scalar(
        "SELECT digest FROM manifests WHERE vault_id = $1 AND version_id = $2 AND visible LIMIT 1",
    )
    .bind(vault.0.as_slice())
    .bind(version.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(Problem::not_found)?;
    Digest::from_slice(&manifest).map_err(|e| Problem::internal(e.message))
}

/// `POST /vaults/{vault}/conversions`: lends one version to the converter.
pub async fn start(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::Conversion>> {
    let vault = parse_id(&vault)?;
    let (_, who) = vault_auth(&state, vault, &headers, &method, &uri, &body, caps::READ).await?;
    let c = converter(&state)?;
    let req: wire::StartConversion = serde_json::from_slice(&body)
        .map_err(|e| Problem::bad_request(format!("the body: {e}")))?;
    let version = parse_id(&req.version_id)?;
    if req.grant.len() > GRANT_BYTES {
        return Err(Problem::bad_request("the grant is too large"));
    }
    let manifest = manifest_of(&state, vault, version).await?;
    // Two random identifiers: 256 bits that nobody guesses.
    let ticket = format!("{}{}", Id::random(), Id::random());
    let id = Id::random().hex();
    {
        let mut running = c.running.lock().expect("conversions");
        // One for each device; the converter ends the former too.
        running.retain(|_, r| r.device != who.device && r.last.elapsed() < TICKET);
        running.insert(
            id.clone(),
            Running {
                vault,
                version,
                device: who.device,
                manifest,
                ticket: ticket.clone(),
                last: Instant::now(),
            },
        );
    }
    let ask = c
        .http
        .post(format!("{}/start", c.url))
        .json(&serde_json::json!({
            "id": id, "ticket": ticket, "version": version.hex(), "device": who.device.hex(),
            "grant": wire::b64::encode(&req.grant),
        }));
    let refused = |status, code, message: &str| Err(Problem::new(status, code, message));
    let answer = c.ask(ask, 64 << 10).await;
    let done = match answer {
        Ok((200, facts)) => {
            return Ok(Json(wire::Conversion {
                conversion_id: id,
                facts: facts.to_vec(),
            }))
        }
        Ok((409, _)) => refused(
            StatusCode::CONFLICT,
            "converterBusy",
            "the server converts as many videos as it may at once",
        ),
        Ok((412, _)) => refused(
            StatusCode::CONFLICT,
            "converterRestarted",
            "the converter has another key now",
        ),
        Ok(_) => refused(
            StatusCode::UNPROCESSABLE_ENTITY,
            "conversionFailed",
            "the server cannot convert this file",
        ),
        Err(e) => Err(e),
    };
    c.forget(&id);
    done
}

/// Refuses whoever did not start this conversion.
fn mine(c: &Converter, id: &str, vault: Id, device: Id) -> Result<()> {
    let mut running = c.running.lock().expect("conversions");
    match running.get_mut(id) {
        Some(r) if r.vault == vault && r.device == device => {
            r.last = Instant::now();
            Ok(())
        }
        _ => Err(Problem::not_found()),
    }
}

/// `GET /vaults/{vault}/conversions/{conversion}/runs/{run}/pieces/{piece}`:
/// the next sealed piece, 202 while it is not ready, and 204 at the end.
pub async fn piece(
    State(state): State<SharedState>,
    Path((vault, id, run, piece)): Path<(String, String, u64, u64)>,
    Query(q): Query<wire::PieceQuery>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Response> {
    let vault = parse_id(&vault)?;
    let (_, who) = vault_auth(&state, vault, &headers, &method, &uri, &[], caps::READ).await?;
    let c = converter(&state)?;
    mine(c, &id, vault, who.device)?;
    let ask = c
        .http
        .get(format!("{}/piece/{id}/{run}/{piece}/{}", c.url, q.at));
    match c.ask(ask, PIECE_BYTES).await? {
        (200, bytes) => {
            let kind = [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (header::CACHE_CONTROL, "no-store"),
            ];
            Ok((kind, bytes).into_response())
        }
        (202, _) => Ok(StatusCode::ACCEPTED.into_response()),
        (204, _) => Ok(StatusCode::NO_CONTENT.into_response()),
        _ => Err(Problem::not_found()),
    }
}

/// `DELETE /vaults/{vault}/conversions/{conversion}`.
pub async fn end(
    State(state): State<SharedState>,
    Path((vault, id)): Path<(String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<StatusCode> {
    let vault = parse_id(&vault)?;
    let (_, who) = vault_auth(&state, vault, &headers, &method, &uri, &[], caps::READ).await?;
    let c = converter(&state)?;
    mine(c, &id, vault, who.device)?;
    let (status, _) = c
        .ask(c.http.delete(format!("{}/{id}", c.url)), 1 << 10)
        .await?;
    if status != 204 {
        return Err(no_converter());
    }
    c.forget(&id);
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /conversion-objects/{ticket}/{object}`: for the converter only.
pub async fn object(
    State(state): State<SharedState>,
    Path((ticket, object)): Path<(String, String)>,
) -> Result<Response> {
    let (vault, version, manifest) = converter(&state)?
        .at(&ticket)
        .ok_or_else(Problem::not_found)?;
    if object == "manifest" {
        let bytes = crate::catalog::manifest_bytes(&state, vault, &manifest).await?;
        return Ok(bytes.into_response());
    }
    crate::transfer::whole_object(&state, vault, version, parse_id(&object)?).await
}
