//! Files that the server downloads from the web for a person. The fetcher, a
//! program beside this one, connects to the website and encrypts what comes.
//! This service passes sealed messages between it and the devices, opens an
//! upload session for each file, takes encrypted segments for them, and keeps
//! what a device needs to finish. It never sees a link, and nothing gets into
//! a vault before a device signed it. For a ZIP file of the vault that a person
//! lets the fetcher unzip, it gives it the encrypted segments of that version.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use drive_archive::model::caps;
use drive_archive::{Digest, Id};
use drive_protocol as wire;
use drive_protocol::fetch::{FACTS_BYTES, LOOK_BYTES, MOST_FILES, SEALED_BYTES};
use sqlx::Row;

use crate::jobs::vault_auth;
use crate::problem::{Problem, Result};
use crate::transfer::{load_session, open_sessions, store_segment};
use crate::{parse_id, AppState, SharedState};

/// How long one device has for a step of finishing a download.
const LEASE_SECONDS: i32 = 120;
/// The downloads of one vault that are not over.
const MOST: i64 = 50;
const AGE: &[u8] = b"age-encryption.org/v1\n";

/// The fetcher of a deployment that has one.
pub struct Fetcher {
    url: String,
    silent: i32,
    http: reqwest::Client,
    /// The looks into ZIP files that go on now, by their tickets.
    looks: Mutex<HashMap<String, Source>>,
}

/// The one version that a ticket reads.
#[derive(Clone, Copy)]
struct Source {
    vault: Id,
    version: Id,
    manifest: Digest,
}

impl Source {
    async fn new(state: &AppState, vault: Id, version: &str) -> Result<Self> {
        let version = parse_id(version)?;
        let manifest = crate::conversions::manifest_of(state, vault, version).await?;
        Ok(Self {
            vault,
            version,
            manifest,
        })
    }
}

/// Takes the ticket of a look back when the look ends, however it does.
struct Looking<'a>(&'a Fetcher, String);

impl Drop for Looking<'_> {
    fn drop(&mut self) {
        self.0.looks.lock().expect("looks").remove(&self.1);
    }
}

/// Two random identifiers: 256 bits that nobody guesses.
fn new_ticket() -> String {
    format!("{}{}", Id::random(), Id::random())
}

/// What a device needs for a download, and for one that reads a version.
fn needs(version: Option<&String>) -> u64 {
    caps::CONTRIBUTE | version.map_or(0, |_| caps::READ)
}

impl Fetcher {
    pub fn new(c: &crate::config::Fetcher) -> std::result::Result<Self, String> {
        if !c.url.starts_with("http://") && !c.url.starts_with("https://") {
            return Err("the address of the fetcher is no address".into());
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            // A look waits for a website, and may read a whole small file.
            // The client waits for two minutes.
            .timeout(Duration::from_secs(100))
            .no_proxy()
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            url: c.url.trim_end_matches('/').into(),
            silent: c.silent_seconds.min(86_400) as i32,
            http,
            looks: Mutex::default(),
        })
    }

    async fn ask(&self, r: reqwest::RequestBuilder, most: usize) -> Result<(u16, Bytes)> {
        let away = |e: reqwest::Error| match e.is_timeout() && !e.is_connect() {
            true => Problem::new(
                StatusCode::BAD_GATEWAY,
                "linkSlow",
                "the website takes too long",
            ),
            false => no_fetcher(),
        };
        let answer = r.send().await.map_err(away)?;
        let status = answer.status().as_u16();
        if answer.content_length().is_none_or(|n| n > most as u64) {
            return Err(no_fetcher());
        }
        Ok((status, answer.bytes().await.map_err(away)?))
    }
}

fn no_fetcher() -> Problem {
    Problem::new(
        StatusCode::NOT_FOUND,
        "noFetcher",
        "this server downloads nothing from the web",
    )
}

fn fetcher(state: &AppState) -> Result<&Fetcher> {
    state.fetcher.as_ref().ok_or_else(no_fetcher)
}

/// What the fetcher refused.
fn refused(status: u16) -> Problem {
    match status {
        409 => Problem::new(
            StatusCode::CONFLICT,
            "fetcherBusy",
            "the server downloads as much as it may at once",
        ),
        412 => Problem::new(
            StatusCode::CONFLICT,
            "fetcherRestarted",
            "the fetcher has another key now",
        ),
        _ => no_fetcher(),
    }
}

fn body_of<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| Problem::bad_request(format!("the body: {e}")))
}

/// `GET /vaults/{vault}/fetcher`: the key of the fetcher.
pub async fn describe(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::FetcherInfo>> {
    let vault = parse_id(&vault)?;
    vault_auth(
        &state,
        vault,
        &headers,
        &method,
        &uri,
        &[],
        caps::CONTRIBUTE,
    )
    .await?;
    let f = fetcher(&state)?;
    let ask = f
        .http
        .get(format!("{}/key", f.url))
        .timeout(Duration::from_secs(5));
    let (status, body) = f.ask(ask, 1 << 10).await?;
    let public_key = String::from_utf8(body.to_vec()).map_err(|_| no_fetcher())?;
    if status != 200 {
        return Err(no_fetcher());
    }
    Ok(Json(wire::FetcherInfo {
        public_key,
        unzips: true,
    }))
}

/// `POST /vaults/{vault}/fetcher/looks`: what is at a link, both sealed.
pub async fn look(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::LinkFound>> {
    let vault = parse_id(&vault)?;
    let req: wire::LookAtLink = body_of(&body)?;
    let need = needs(req.version_id.as_ref());
    vault_auth(&state, vault, &headers, &method, &uri, &body, need).await?;
    crate::accounts::may_store(&state, vault, &headers).await?;
    let f = fetcher(&state)?;
    if req.look.len() > LOOK_BYTES {
        return Err(Problem::bad_request("the look is too large"));
    }
    let mut address = format!("{}/look", f.url);
    let mut _looking = None;
    if let Some(version) = &req.version_id {
        let source = Source::new(&state, vault, version).await?;
        let ticket = new_ticket();
        address = format!("{address}/{ticket}");
        f.looks
            .lock()
            .expect("looks")
            .insert(ticket.clone(), source);
        _looking = Some(Looking(f, ticket));
    }
    let ask = f.http.post(address).body(req.look);
    match f.ask(ask, SEALED_BYTES).await? {
        (200, found) => Ok(Json(wire::LinkFound {
            found: found.to_vec(),
        })),
        (status, _) => Err(refused(status)),
    }
}

/// `POST /vaults/{vault}/fetches`: opens the sessions and gives the order to
/// the fetcher.
pub async fn start(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::FetchInfo>> {
    let vault = parse_id(&vault)?;
    let req: wire::StartFetch = body_of(&body)?;
    let need = needs(req.version_id.as_ref());
    let (_, who) = vault_auth(&state, vault, &headers, &method, &uri, &body, need).await?;
    let f = fetcher(&state)?;
    let id = parse_id(&req.fetch_id)?;
    if let Some(have) = one(&state, vault, id).await? {
        return Ok(Json(have));
    }
    let max = drive_archive::crypto::MAX_SEGMENT_CIPHERTEXT as u64 + 65536;
    let segments: usize = req.files.iter().map(Vec::len).sum();
    if req.files.is_empty()
        || req.files.len() > MOST_FILES
        || segments > 10_000_000
        || req.files.iter().flatten().any(|&b| b > max)
        || req.targets.len() > 16
        || req.targets.iter().any(|t| t.len() > 64)
        || req.order.len() > SEALED_BYTES
        || req.record.len() > SEALED_BYTES
        || !req.record.starts_with(AGE)
    {
        return Err(Problem::bad_request("the download is outside the limits"));
    }
    crate::accounts::may_store(&state, vault, &headers).await?;
    let open: i64 = sqlx::query_scalar("SELECT count(*) FROM fetches WHERE vault_id = $1")
        .bind(vault.0.as_slice())
        .fetch_one(&state.db)
        .await?;
    if open >= MOST {
        return Err(refused(409));
    }
    let source = match &req.version_id {
        Some(v) => Some(Source::new(&state, vault, v).await?),
        None => None,
    };
    // The former one gives its space back first. Of two devices that start it
    // again only one gets it, and it stays to be seen when this one fails.
    let former = req.replaces.as_deref().map(parse_id).transpose()?;
    let lease = Id::random();
    if let Some(former) = former {
        give_up(&state, vault, former, lease).await?;
    }
    let ticket = new_ticket();
    let new = New {
        fetch: id,
        ticket: Digest::of(ticket.as_bytes()),
        record: req.record,
        source,
    };
    let all: Vec<(Id, Vec<u64>)> = req
        .files
        .into_iter()
        .map(|bounds| (Id::random(), bounds))
        .collect();
    let begun = async {
        open_sessions(&state, vault, &who, &all, &req.targets, Some(&new)).await?;
        let ask = f
            .http
            .post(format!("{}/start", f.url))
            .json(&serde_json::json!({
                "id": id.hex(), "ticket": ticket, "order": wire::b64::encode(&req.order),
            }));
        match f.ask(ask, 1 << 10).await {
            Ok((204, _)) => Ok(()),
            Ok((status, _)) => Err(refused(status)),
            Err(e) => Err(e),
        }
    };
    if let Err(e) = begun.await {
        close(&state, vault, id, None).await?;
        if let Some(former) = former {
            let full = e.code == "quotaExceeded";
            sqlx::query("UPDATE fetches SET lease_until = now(), reason = $2 WHERE fetch_id = $1")
                .bind(former.0.as_slice())
                .bind(if full { "quotaExceeded" } else { "stopped" })
                .execute(&state.db)
                .await?;
        }
        return Err(e);
    }
    if let Some(former) = former {
        close(&state, vault, former, Some(lease)).await?;
    }
    one(&state, vault, id)
        .await?
        .map(Json)
        .ok_or_else(Problem::not_found)
}

/// A download that is kept together with its sessions.
pub(crate) struct New {
    fetch: Id,
    ticket: Digest,
    record: Vec<u8>,
    source: Option<Source>,
}

impl New {
    pub(crate) async fn keep(
        &self,
        tx: &mut sqlx::PgConnection,
        vault: Id,
        device: Id,
        sessions: &[Id],
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO fetches (fetch_id, vault_id, device_id, ticket_digest, record, state, \
             source_version, source_manifest) VALUES ($1, $2, $3, $4, $5, 'waiting', $6, $7)",
        )
        .bind(self.fetch.0.as_slice())
        .bind(vault.0.as_slice())
        .bind(device.0.as_slice())
        .bind(self.ticket.0.as_slice())
        .bind(&self.record)
        .bind(self.source.map(|s| s.version.0.to_vec()))
        .bind(self.source.map(|s| s.manifest.0.to_vec()))
        .execute(&mut *tx)
        .await?;
        let sessions: Vec<Vec<u8>> = sessions.iter().map(|s| s.0.to_vec()).collect();
        sqlx::query(
            "INSERT INTO fetch_files (fetch_id, file_index, session_id) \
             SELECT $1, s.n - 1, s.id FROM unnest($2::bytea[]) WITH ORDINALITY s (id, n)",
        )
        .bind(self.fetch.0.as_slice())
        .bind(sessions)
        .execute(&mut *tx)
        .await?;
        Ok(())
    }
}

/// Stops a download that another one replaces, for one device at a time.
async fn give_up(state: &AppState, vault: Id, fetch: Id, lease: Id) -> Result<()> {
    let mut tx = state.db.begin().await?;
    let mine = sqlx::query(
        "UPDATE fetches SET state = 'failed', reason = 'stopped', lease = $3, \
         lease_until = now() + make_interval(secs => $4) WHERE vault_id = $1 AND fetch_id = $2 \
         AND (lease_until IS NULL OR lease_until <= now())",
    )
    .bind(vault.0.as_slice())
    .bind(fetch.0.as_slice())
    .bind(lease.0.as_slice())
    .bind(f64::from(LEASE_SECONDS))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if mine == 0 {
        return Err(Problem::not_found());
    }
    fence(&mut tx, fetch).await?;
    tx.commit().await?;
    Ok(())
}

const SHOWN: &str = "SELECT fetch_id, record, reason, bytes, \
     CASE WHEN state IN ('waiting', 'fetching') \
         AND last_activity < now() - make_interval(secs => $2) THEN 'lost' ELSE state END AS state, \
     coalesce(lease_until > now(), false) AS taken, \
     extract(epoch FROM created_at)::bigint AS created \
     FROM fetches WHERE vault_id = $1";

fn shown(r: &sqlx::postgres::PgRow) -> wire::FetchInfo {
    wire::FetchInfo {
        fetch_id: hex::encode(r.get::<Vec<u8>, _>("fetch_id")),
        record: r.get("record"),
        state: r.get("state"),
        reason: r.get("reason"),
        bytes: r.get::<i64, _>("bytes") as u64,
        taken: r.get("taken"),
        created_at: r.get::<i64, _>("created") as u64,
    }
}

fn silent(state: &AppState) -> f64 {
    state.fetcher.as_ref().map_or(180, |f| f.silent).into()
}

async fn one(state: &AppState, vault: Id, fetch: Id) -> Result<Option<wire::FetchInfo>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!("{SHOWN} AND fetch_id = $3")))
        .bind(vault.0.as_slice())
        .bind(silent(state))
        .bind(fetch.0.as_slice())
        .fetch_optional(&state.db)
        .await?;
    Ok(row.as_ref().map(shown))
}

/// `GET /vaults/{vault}/fetches`. A server whose fetcher was switched off
/// still shows what it had.
pub async fn list(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Fetches>> {
    let vault = parse_id(&vault)?;
    vault_auth(
        &state,
        vault,
        &headers,
        &method,
        &uri,
        &[],
        caps::CONTRIBUTE,
    )
    .await?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!("{SHOWN} ORDER BY created_at")))
        .bind(vault.0.as_slice())
        .bind(silent(&state))
        .fetch_all(&state.db)
        .await?;
    Ok(Json(wire::Fetches {
        fetches: rows.iter().map(shown).collect(),
    }))
}

/// `POST /vaults/{vault}/fetches/{fetch}/take`: one device finishes it.
pub async fn take(
    State(state): State<SharedState>,
    Path((vault, fetch)): Path<(String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::TakenFetch>> {
    let (vault, fetch) = (parse_id(&vault)?, parse_id(&fetch)?);
    let (_, who) = vault_auth(
        &state,
        vault,
        &headers,
        &method,
        &uri,
        &body,
        caps::CONTRIBUTE,
    )
    .await?;
    let req: wire::TakeFetch = body_of(&body)?;
    let lease = parse_id(&req.lease)?;
    let mut tx = state.db.begin().await?;
    let taken = sqlx::query(
        "UPDATE fetches SET lease = $3, lease_until = now() + make_interval(secs => $4) \
         WHERE vault_id = $1 AND fetch_id = $2 AND state = 'fetched' \
         AND (lease IS NULL OR lease = $3 OR lease_until < now())",
    )
    .bind(vault.0.as_slice())
    .bind(fetch.0.as_slice())
    .bind(lease.0.as_slice())
    .bind(f64::from(LEASE_SECONDS))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if taken == 0 {
        return Err(match one(&state, vault, fetch).await? {
            Some(_) => Problem::conflict("fetchTaken", "another device finishes this download"),
            None => Problem::not_found(),
        });
    }
    // The device signs the manifests, and a session takes only its own.
    sqlx::query(
        "UPDATE upload_sessions SET device_id = $2, last_activity = now() WHERE state = 'open' \
         AND session_id IN (SELECT session_id FROM fetch_files WHERE fetch_id = $1)",
    )
    .bind(fetch.0.as_slice())
    .bind(who.device.0.as_slice())
    .execute(&mut *tx)
    .await?;
    let rows = sqlx::query(
        "SELECT s.session_id, s.state FROM fetch_files f JOIN upload_sessions s USING (session_id) \
         WHERE f.fetch_id = $1 ORDER BY f.file_index",
    )
    .bind(fetch.0.as_slice())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(wire::TakenFetch {
        sessions: rows
            .iter()
            .map(|r| wire::TakenSession {
                session_id: hex::encode(r.get::<Vec<u8>, _>(0)),
                state: r.get(1),
            })
            .collect(),
    }))
}

/// `GET /vaults/{vault}/fetches/{fetch}/files/{file}`: the sealed facts.
pub async fn facts(
    State(state): State<SharedState>,
    Path((vault, fetch, file)): Path<(String, String, u32)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Response> {
    let (vault, fetch) = (parse_id(&vault)?, parse_id(&fetch)?);
    vault_auth(
        &state,
        vault,
        &headers,
        &method,
        &uri,
        &[],
        caps::CONTRIBUTE,
    )
    .await?;
    let facts: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT f.facts FROM fetch_files f JOIN fetches USING (fetch_id) \
         WHERE vault_id = $1 AND fetch_id = $2 AND f.file_index = $3 AND f.facts IS NOT NULL",
    )
    .bind(vault.0.as_slice())
    .bind(fetch.0.as_slice())
    .bind(i32::try_from(file).map_err(|_| Problem::not_found())?)
    .fetch_optional(&state.db)
    .await?;
    let head = [
        (header::CONTENT_TYPE, "application/octet-stream"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    Ok((head, facts.ok_or_else(Problem::not_found)?).into_response())
}

/// Ends a download: its sessions take nothing more, and its row goes. While
/// a device finishes it, only that one can. False when there is none.
async fn close(state: &AppState, vault: Id, fetch: Id, lease: Option<Id>) -> Result<bool> {
    let mut tx = state.db.begin().await?;
    let row = sqlx::query(
        "SELECT coalesce(lease_until > now() AND lease IS DISTINCT FROM $3, false) FROM fetches \
         WHERE vault_id = $1 AND fetch_id = $2 FOR UPDATE",
    )
    .bind(vault.0.as_slice())
    .bind(fetch.0.as_slice())
    .bind(lease.map(|l| l.0.to_vec()))
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else { return Ok(false) };
    if row.get(0) {
        return Err(Problem::conflict(
            "fetchTaken",
            "another device finishes this download",
        ));
    }
    let sessions: Vec<Vec<u8>> = fence(&mut tx, fetch).await?;
    sqlx::query("DELETE FROM fetches WHERE fetch_id = $1")
        .bind(fetch.0.as_slice())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    // The fetcher hears it with its next word at the latest.
    if let Some(f) = &state.fetcher {
        let ask = f.http.delete(format!("{}/{}", f.url, fetch.hex()));
        let _ = f.ask(ask.timeout(Duration::from_secs(5)), 1 << 10).await;
    }
    for s in sessions {
        if let Ok(s) = Id::from_slice(&s) {
            state.writes.settled(s, Duration::from_secs(60)).await;
        }
    }
    Ok(true)
}

async fn fence(tx: &mut sqlx::PgConnection, fetch: Id) -> Result<Vec<Vec<u8>>> {
    Ok(sqlx::query_scalar(
        "UPDATE upload_sessions SET state = 'fenced', last_activity = now() WHERE state = 'open' \
         AND session_id IN (SELECT session_id FROM fetch_files WHERE fetch_id = $1) \
         RETURNING session_id",
    )
    .bind(fetch.0.as_slice())
    .fetch_all(tx)
    .await?)
}

/// `DELETE /vaults/{vault}/fetches/{fetch}`: cancels, dismisses or, with its
/// lease, ends one whose files are in the vault.
pub async fn end(
    State(state): State<SharedState>,
    Path((vault, fetch)): Path<(String, String)>,
    Query(q): Query<wire::EndFetch>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<StatusCode> {
    let (vault, fetch) = (parse_id(&vault)?, parse_id(&fetch)?);
    vault_auth(
        &state,
        vault,
        &headers,
        &method,
        &uri,
        &[],
        caps::CONTRIBUTE,
    )
    .await?;
    let lease = q.lease.as_deref().map(parse_id).transpose()?;
    match close(&state, vault, fetch, lease).await? {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(Problem::not_found()),
    }
}

// -- for the fetcher ---------------------------------------------------------------

/// The running download that a ticket belongs to.
async fn by_ticket(state: &AppState, ticket: &str) -> Result<(Id, Id)> {
    let row = sqlx::query(
        "SELECT fetch_id, vault_id FROM fetches WHERE ticket_digest = $1 \
         AND state IN ('waiting', 'fetching')",
    )
    .bind(Digest::of(ticket.as_bytes()).0.as_slice())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(Problem::not_found)?;
    let id =
        |i| Id::from_slice(&row.get::<Vec<u8>, _>(i)).map_err(|e| Problem::internal(e.message));
    Ok((id(0)?, id(1)?))
}

/// `GET /fetch-objects/{ticket}/source/{object}`: the manifest or an encrypted
/// segment of the ZIP file that a look or a download reads.
pub async fn source(
    State(state): State<SharedState>,
    Path((ticket, object)): Path<(String, String)>,
) -> Result<Response> {
    let looks = |f: &Fetcher| f.looks.lock().expect("looks").get(&ticket).copied();
    let s = match state.fetcher.as_ref().and_then(looks) {
        Some(s) => s,
        None => {
            let (fetch, vault) = by_ticket(&state, &ticket).await?;
            let row = sqlx::query(
                "SELECT source_version, source_manifest FROM fetches WHERE fetch_id = $1 \
                 AND source_version IS NOT NULL AND source_manifest IS NOT NULL",
            )
            .bind(fetch.0.as_slice())
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(Problem::not_found)?;
            let bad = |e: drive_archive::ArchiveError| Problem::internal(e.message);
            let bytes = |k| row.get::<Vec<u8>, _>(k);
            Source {
                vault,
                version: Id::from_slice(&bytes("source_version")).map_err(bad)?,
                manifest: Digest::from_slice(&bytes("source_manifest")).map_err(bad)?,
            }
        }
    };
    if object == "manifest" {
        let bytes = crate::catalog::manifest_bytes(&state, s.vault, &s.manifest).await?;
        return Ok(bytes.into_response());
    }
    crate::transfer::whole_object(&state, s.vault, s.version, parse_id(&object)?).await
}

/// `PUT /fetch-objects/{ticket}/{file}/segments/{index}`.
pub async fn put_segment(
    State(state): State<SharedState>,
    Path((ticket, file, index)): Path<(String, u32, u64)>,
    Query(q): Query<wire::SegmentQuery>,
    body: Bytes,
) -> Result<StatusCode> {
    let (fetch, vault) = by_ticket(&state, &ticket).await?;
    let session: Vec<u8> = sqlx::query_scalar(
        "SELECT session_id FROM fetch_files WHERE fetch_id = $1 AND file_index = $2",
    )
    .bind(fetch.0.as_slice())
    .bind(i32::try_from(file).map_err(|_| Problem::not_found())?)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(Problem::not_found)?;
    let session = Id::from_slice(&session).map_err(|e| Problem::internal(e.message))?;
    // Before the look at the session, as for the segment of a device.
    let _writing = state.writes.enter(session);
    let s = load_session(&state, session).await?;
    crate::accounts::may_store_for(&state, vault).await?;
    store_segment(&state, &s, index, &q, body).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /fetch-objects/{ticket}/{file}/facts`: a file arrived whole.
pub async fn put_facts(
    State(state): State<SharedState>,
    Path((ticket, file)): Path<(String, u32)>,
    body: Bytes,
) -> Result<StatusCode> {
    let (fetch, _) = by_ticket(&state, &ticket).await?;
    if body.len() > FACTS_BYTES || !body.starts_with(AGE) {
        return Err(Problem::bad_request("these are no sealed facts"));
    }
    let known =
        sqlx::query("UPDATE fetch_files SET facts = $3 WHERE fetch_id = $1 AND file_index = $2")
            .bind(fetch.0.as_slice())
            .bind(i32::try_from(file).map_err(|_| Problem::not_found())?)
            .bind(&body[..])
            .execute(&state.db)
            .await?;
    match known.rows_affected() {
        1 => Ok(StatusCode::NO_CONTENT),
        _ => Err(Problem::not_found()),
    }
}

/// `POST /fetch-objects/{ticket}/news`: it lives, it is through, or it failed.
pub async fn news(
    State(state): State<SharedState>,
    Path(ticket): Path<String>,
    body: Bytes,
) -> Result<StatusCode> {
    let (fetch, _) = by_ticket(&state, &ticket).await?;
    let news: wire::FetchNews = body_of(&body)?;
    let reason = news.reason.as_deref().unwrap_or("stopped");
    // One of the known words: nothing else of the fetcher is shown or kept.
    let known = drive_protocol::fetch::REASONS
        .iter()
        .find(|r| r.0 == reason);
    let reason = known.map_or("stopped", |r| r.0);
    let mut state_now = match news.state.as_str() {
        s @ ("waiting" | "fetching" | "fetched" | "failed") => s,
        _ => return Err(Problem::bad_request("an unknown state")),
    };
    let mut tx = state.db.begin().await?;
    if state_now == "fetched" {
        let missing: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM fetch_files WHERE fetch_id = $1 AND facts IS NULL",
        )
        .bind(fetch.0.as_slice())
        .fetch_one(&mut *tx)
        .await?;
        if missing > 0 {
            state_now = "failed";
        }
    }
    let bytes = i64::try_from(news.bytes).unwrap_or(i64::MAX);
    let changed = sqlx::query(
        "UPDATE fetches SET state = $2, reason = $3, bytes = $4, last_activity = now() \
         WHERE fetch_id = $1 AND state IN ('waiting', 'fetching')",
    )
    .bind(fetch.0.as_slice())
    .bind(state_now)
    .bind((state_now == "failed").then_some(reason))
    .bind(bytes)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(Problem::not_found());
    }
    if state_now == "failed" {
        // Its space is free again. The row stays, so that people see why.
        fence(&mut tx, fetch).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
