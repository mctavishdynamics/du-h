//! The service of the drive. It manages ciphertext, quotas, authorization
//! and coordination for clients, and never holds a key that decrypts
//! content, names or previews.
//!
//! This build has the relay route, publication with its export to the
//! recovery roots, the relay of device pairing, and the storage adapter
//! for server-local disks and S3.

pub mod accounts;
pub mod auth;
pub mod catalog;
pub mod check;
pub mod config;
pub mod console;
mod conversions;
pub mod customer;
pub mod dataexport;
pub mod db;
pub mod devices;
pub mod export;
pub mod fault;
mod fetches;
pub mod gc;
pub mod health;
pub mod jobs;
pub mod members;
pub mod metrics;
pub mod outside;
pub mod pending;
pub mod placement;
pub mod problem;
pub mod qualify;
mod quotas;
pub mod records;
pub mod replicate;
pub mod restored;
pub mod storage;
pub mod transfer;
pub mod vaults;
pub mod web;
pub mod workers;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use drive_archive::Id;
use futures::StreamExt;
use sqlx::PgPool;
use tokio::sync::{Notify, Semaphore};

use crate::config::{Config, Limits};
use crate::problem::Problem;
use crate::storage::StorageAdapter;

/// The seconds since the Unix epoch.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) fn parse_id(text: &str) -> problem::Result<Id> {
    Id::parse_hex(text).map_err(|_| Problem::bad_request(format!("not an identifier: {text}")))
}

pub(crate) fn path_and_query(uri: &Uri) -> String {
    uri.path_and_query()
        .map_or_else(|| uri.path().to_string(), |p| p.as_str().to_string())
}

/// The writes in flight per upload session, so that a cancel answers only
/// after they settled.
#[derive(Default)]
pub struct Writes {
    counts: Mutex<HashMap<Id, usize>>,
    changed: Notify,
}

pub struct Writing<'a> {
    writes: &'a Writes,
    session: Id,
}

impl Writes {
    pub fn enter(&self, session: Id) -> Writing<'_> {
        *self
            .counts
            .lock()
            .expect("writes")
            .entry(session)
            .or_default() += 1;
        Writing {
            writes: self,
            session,
        }
    }

    /// The sessions with a write in flight.
    pub fn busy(&self) -> Vec<Id> {
        self.counts
            .lock()
            .expect("writes")
            .keys()
            .copied()
            .collect()
    }

    pub async fn settled(&self, session: Id, limit: Duration) {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            // Listening starts before the look, so that no end is missed.
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self
                .counts
                .lock()
                .expect("writes")
                .get(&session)
                .is_none_or(|&n| n == 0)
            {
                return;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return;
            }
        }
    }
}

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        let mut counts = self.writes.counts.lock().expect("writes");
        if let Some(n) = counts.get_mut(&self.session) {
            *n -= 1;
            if *n == 0 {
                counts.remove(&self.session);
            }
        }
        self.writes.changed.notify_waiters();
    }
}

pub struct AppState {
    pub db: PgPool,
    pub oidc: auth::Oidc,
    /// The storage targets; the first is the primary target of objects.
    pub targets: Vec<Arc<dyn StorageAdapter>>,
    /// The same targets, for the mark that each must show.
    pub marked: Vec<Arc<storage::Marked>>,
    /// What each target last answered: when, and the problem if any.
    pub answers: Mutex<HashMap<String, (std::time::Instant, Option<String>)>>,
    /// When each background loop last gave a sign of life.
    rounds: Mutex<HashMap<&'static str, std::time::Instant>>,
    /// For each target, how much it may hold, where the operator said so.
    pub capacity: Vec<Option<u64>>,
    /// Answers since the start, for the metrics.
    pub requests: metrics::Requests,
    /// The rooms for files, unfinished uploads and previews at each target.
    pub quotas: Vec<config::Quotas>,
    /// Held while an upload gets its place, so that two that start at once
    /// see each other.
    pub landing: tokio::sync::Mutex<()>,
    /// What each target is used for.
    pub states: Vec<config::TargetState>,
    /// At how many targets each object should be, where the configuration
    /// does not say it.
    remembered: std::sync::atomic::AtomicUsize,
    /// Whether every target holds everything, or each object is at some.
    pub placement: config::Placement,
    /// The objects were spread before and are being brought together.
    mixed: std::sync::atomic::AtomicBool,
    /// For each target, whether it is an asynchronous replica.
    pub replica: Vec<bool>,
    /// The recovery roots of publication: every active target that is not a
    /// replica, the primary first.
    pub roots: Vec<Arc<dyn StorageAdapter>>,
    pub replicate_notify: Notify,
    /// Wakes the copies to the storages of customers.
    pub customer_notify: Notify,
    /// Set on a deployment that takes several accounts.
    pub hosted: Option<accounts::Hosted>,
    /// Wakes the check of the targets.
    pub check_notify: Notify,
    pub limits: Limits,
    pub web: Option<config::Web>,
    pub vaults: vaults::Vaults,
    pub export_notify: Notify,
    /// Tells the commits that wait that a revision became visible.
    pub visible_notify: Notify,
    /// The relay buffer budget, in KiB permits.
    pub budget: Arc<Semaphore>,
    pub writes: Writes,
    pub alerts: Option<Alerts>,
    pub converter: Option<conversions::Converter>,
    pub fetcher: Option<fetches::Fetcher>,
}

/// Where alerts go, with the secret address read.
pub struct Alerts {
    pub url: String,
    pub heartbeat: Option<String>,
    pub after: f64,
    pub database_backup: bool,
    http: reqwest::Client,
}

pub type SharedState = Arc<AppState>;

impl AppState {
    pub fn primary(&self) -> &Arc<dyn StorageAdapter> {
        &self.targets[0]
    }

    /// The objects were spread and are not everywhere again yet.
    pub fn mixed(&self) -> bool {
        self.mixed.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Some target can lack an object without a fault.
    pub fn places(&self) -> bool {
        self.placement.spread || self.mixed()
    }

    /// Whether the target takes new objects.
    pub fn takes(&self, at: usize) -> bool {
        self.states[at] == config::TargetState::Active
    }

    /// Whether the target can lack an object without a fault.
    pub fn partial(&self, at: usize) -> bool {
        self.places() || !self.takes(at)
    }

    /// Whether a copy at the target counts as one that stays.
    pub fn counts(&self, at: usize) -> bool {
        use config::TargetState::*;
        matches!(self.states[at], Active | ReadOnly)
    }

    /// Whether a target is being emptied.
    pub fn drains(&self) -> bool {
        (0..self.states.len()).any(|at| !self.counts(at))
    }

    /// At how many targets each object should be.
    pub fn copies(&self) -> usize {
        let remembered = self.remembered.load(std::sync::atomic::Ordering::SeqCst);
        self.placement.copies.unwrap_or(remembered)
    }

    /// Notes that a background loop is alive: at each round, and within a
    /// long one at each step.
    pub fn round(&self, name: &'static str) {
        let mut rounds = self.rounds.lock().expect("rounds");
        rounds.insert(name, std::time::Instant::now());
    }

    /// Notes that a background loop begins a round, so that the one before is
    /// complete. In a debug build a test can count them in the file that
    /// `DRIVE_TEST_ROUNDS` names, to know that the loop saw what it left alone.
    pub fn begin_round(&self, name: &'static str) {
        self.round(name);
        #[cfg(debug_assertions)]
        if let Some(file) = std::env::var_os("DRIVE_TEST_ROUNDS") {
            use std::io::Write;
            let file = std::fs::File::options()
                .create(true)
                .append(true)
                .open(file);
            let _ = file.and_then(|mut f| f.write_all(format!("{name}\n").as_bytes()));
        }
    }

    /// The background loops without a sign of life for more than an hour.
    pub fn stalled(&self) -> Vec<&'static str> {
        let limit = Duration::from_secs(3600 + self.limits.staging_cleanup_seconds);
        let rounds = self.rounds.lock().expect("rounds");
        rounds
            .iter()
            .filter(|(_, at)| at.elapsed() > limit)
            .map(|(name, _)| *name)
            .collect()
    }
}

/// Opens the database and the targets, and reconciles publication with
/// the recovery roots before any write.
pub async fn start(config: &Config) -> Result<SharedState, String> {
    let state = open(config).await?;
    reconcile(&state).await?;
    Ok(state)
}

/// Opens the database and names the targets, without a question to them.
async fn open(config: &Config) -> Result<SharedState, String> {
    let db = db::connect(&config.database.value()?).await?;
    // A target that was emptied and retired is not asked for anything.
    let gone = placement::retired(&db, config).await?;
    let used: Vec<&config::Target> = config
        .targets
        .iter()
        .filter(|t| !gone.iter().any(|g| g == t.id()))
        .collect();
    let states: Vec<config::TargetState> = used.iter().map(|t| t.state()).collect();
    let marked = used
        .iter()
        .map(|t| Ok(Arc::new(storage::open(t)?)))
        .collect::<Result<Vec<_>, String>>()?;
    let targets: Vec<Arc<dyn StorageAdapter>> = marked
        .iter()
        .map(|t| t.clone() as Arc<dyn StorageAdapter>)
        .collect();
    let replica: Vec<bool> = used.iter().map(|t| t.replica()).collect();
    let roots = targets
        .iter()
        .zip(replica.iter().zip(&states))
        .filter(|(_, (r, s))| !**r && **s == config::TargetState::Active)
        .map(|(t, _)| t.clone())
        .collect();
    let budget = transfer::budget_permits(&config.limits) as usize;
    let alerts = alerts(config)?;
    Ok(Arc::new(AppState {
        oidc: auth::Oidc::new(config.identity.clone(), db.clone(), &config.limits),
        db,
        targets,
        marked,
        answers: Mutex::default(),
        rounds: Mutex::default(),
        capacity: used.iter().map(|t| t.capacity()).collect(),
        remembered: states.len().into(),
        quotas: used.iter().map(|t| t.quotas()).collect(),
        landing: Default::default(),
        requests: Default::default(),
        states,
        placement: config.placement.clone(),
        mixed: false.into(),
        replica,
        roots,
        replicate_notify: Notify::new(),
        customer_notify: Notify::new(),
        hosted: accounts::Hosted::new(config)?,
        check_notify: Notify::new(),
        limits: config.limits.clone(),
        web: config.web.clone(),
        converter: match &config.converter {
            Some(c) => Some(conversions::Converter::new(&c.url)?),
            None => None,
        },
        fetcher: match &config.fetcher {
            Some(c) => Some(fetches::Fetcher::new(c)?),
            None => None,
        },
        vaults: vaults::Vaults::default(),
        export_notify: Notify::new(),
        visible_notify: Notify::new(),
        budget: Arc::new(Semaphore::new(budget)),
        writes: Writes::default(),
        alerts,
    }))
}

/// The one that the database remembers as the main storage.
async fn former_primary(state: &AppState) -> Result<Option<String>, String> {
    sqlx::query_scalar("SELECT value FROM service_state WHERE name = 'primary'")
        .fetch_optional(&state.db)
        .await
        .map_err(|e| e.to_string())
}

async fn remember_primary(state: &AppState) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO service_state (name, value) VALUES ('primary', $1) \
         ON CONFLICT (name) DO UPDATE SET value = excluded.value",
    )
    .bind(state.primary().target_id())
    .execute(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Another storage becomes the main one only when it has everything: it
/// covers each vault, and a whole check since the last change found no loss.
async fn check_primary(state: &AppState) -> Result<(), String> {
    let id = state.primary().target_id();
    let Some(before) = former_primary(state).await?.filter(|b| b != id) else {
        return remember_primary(state).await;
    };
    let ready: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM vaults v \
             WHERE coalesce((SELECT max(number) FROM revisions r WHERE r.vault_id = v.vault_id), 0) \
               > coalesce((SELECT covered FROM replica_progress p \
                   WHERE p.vault_id = v.vault_id AND p.target_id = $1), 0)) \
           AND EXISTS (SELECT 1 FROM target_checks c WHERE c.target_id = $1 \
             AND c.lost = 0 AND c.unreadable = 0 \
             AND c.finished_at >= coalesce((SELECT max(visible_at) FROM revisions), c.finished_at))",
    )
    .bind(id)
    .fetch_one(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    // On a new server the old disk is gone and the database comes from a
    // backup: the start that ends the restore goes on.
    if !ready && restored::just_restored(state).await? {
        tracing::warn!(
            "the storage {id} is the main one now, instead of {before}, and may lack something: run \
             `drive-service --config <file> check-target {id}` with the service stopped"
        );
        return remember_primary(state).await;
    }
    if !ready {
        return Err(format!(
            "the storage {id} is not ready to be the main one instead of {before}: it was not checked \
             since the last change, or lacks something. Put {before} first in the configuration again, \
             run `drive-service --config <file> check-target {id}` with the service stopped, and then \
             change the order. If {before} is lost for good, run \
             `drive-service --config <file> accept-new-primary {id}`: what only {before} had is lost"
        ));
    }
    tracing::warn!("the storage {id} is the main one now, instead of {before}");
    remember_primary(state).await
}

/// Makes the first target the main one without a check, when the former one
/// is lost.
pub async fn accept_new_primary(config: &Config, id: &str) -> Result<(), String> {
    let state = open(config).await?;
    if state.primary().target_id() != id {
        return Err(format!(
            "the first target of the configuration is {}, not {id}",
            state.primary().target_id()
        ));
    }
    remember_primary(&state).await
}

/// Forgets what a target had that is lost and not in the configuration.
pub async fn accept_lost_target(config: &Config, id: &str) -> Result<u64, String> {
    let state = open(config).await?;
    placement::accept_lost(&state, id).await
}

/// Takes a vault that only storage holds into the database, for the account
/// with this subject at the identity provider of the configuration.
pub async fn adopt_vault(
    config: &Config,
    vault: &str,
    subject: &str,
    shared: bool,
) -> Result<u64, String> {
    let vault = Id::parse_hex(vault).map_err(|_| format!("not a vault identifier: {vault}"))?;
    let state = open(config).await?;
    for at in 0..state.marked.len() {
        health::take_into_use(&state, at).await?;
    }
    check_primary(&state).await?;
    placement::begin(&state).await?;
    let account = auth::account_key(&config.identity.issuer, subject);
    restored::adopt_vault(&state, vault, &account, shared).await
}

/// Gives the vaults of one account to another one, as after the loss of the
/// identity provider, and ends the web sessions of the former. An account is
/// `<issuer>|<subject>`. Returns the vaults.
pub async fn move_account(config: &Config, from: &str, to: &str) -> Result<Vec<String>, String> {
    let whole = |a: &str| {
        a.split_once('|')
            .is_some_and(|(i, s)| !i.is_empty() && !s.is_empty())
    };
    if !whole(from) || !whole(to) || from == to {
        return Err("name two accounts, each as <issuer>|<subject>".into());
    }
    let issuer = to.split_once('|').map_or("", |(i, _)| i);
    if issuer != config.identity.issuer {
        return Err(format!(
            "the new account must be of the issuer in the configuration, {}",
            config.identity.issuer
        ));
    }
    let e = |x: sqlx::Error| x.to_string();
    let db = db::connect(&config.database.value()?).await?;
    let mut tx = db.begin().await.map_err(e)?;
    let vaults: Vec<Vec<u8>> =
        sqlx::query_scalar("UPDATE vaults SET account = $2 WHERE account = $1 RETURNING vault_id")
            .bind(from)
            .bind(to)
            .fetch_all(&mut *tx)
            .await
            .map_err(e)?;
    // The memberships of a person move too, unless the new account is a
    // member there already.
    let joined = sqlx::query(
        "UPDATE vault_members m SET account = $2 WHERE account = $1 AND NOT EXISTS (SELECT 1 \
         FROM vault_members o WHERE o.vault_id = m.vault_id AND o.account = $2)",
    )
    .bind(from)
    .bind(to)
    .execute(&mut *tx)
    .await
    .map_err(e)?
    .rows_affected();
    if vaults.is_empty() && joined == 0 {
        let known: Vec<String> = sqlx::query_scalar("SELECT DISTINCT account FROM vaults")
            .fetch_all(&mut *tx)
            .await
            .map_err(e)?;
        return Err(format!(
            "no vault belongs to {from}; the accounts with vaults are: {}",
            known.join(", ")
        ));
    }
    accounts::move_to(&mut tx, from, to).await?;
    sqlx::query("DELETE FROM web_sessions WHERE account = $1")
        .bind(from)
        .execute(&mut *tx)
        .await
        .map_err(e)?;
    tx.commit().await.map_err(e)?;
    Ok(vaults.iter().map(hex::encode).collect())
}

/// Brings the database and the storage together before any write.
async fn reconcile(state: &SharedState) -> Result<(), String> {
    check_primary(state).await?;
    accounts::begin(state).await?;
    for at in 0..state.marked.len() {
        // The rest of the start says whether it can do without the target.
        if let Err(e) = health::take_into_use(state, at).await {
            tracing::warn!("{e}");
        }
    }
    placement::begin(state).await?;
    restored::reconcile(state).await?;
    export::reconcile(state).await?;
    replicate::reconcile(state).await
}

/// Copies the visible history to every target, then checks one of them.
pub async fn check_target(config: &Config, id: &str) -> Result<check::Report, String> {
    let state = start(config).await?;
    if state.targets.iter().all(|t| t.target_id() != id) {
        return Err(format!("the configuration names no target {id}"));
    }
    replicate::run_once(&state).await?;
    check::check_target(&state, id).await
}

/// Sends a test message to the address of the alerts. It opens neither the
/// database nor a storage: it works beside the running service, and also
/// when something else is broken.
pub async fn test_alert(config: &Config) -> Result<(), String> {
    health::test(alerts(config)?.as_ref()).await
}

fn alerts(config: &Config) -> Result<Option<Alerts>, String> {
    let Some(a) = &config.alerts else {
        return Ok(None);
    };
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    Ok(Some(Alerts {
        url: a.url.value()?,
        heartbeat: a.heartbeat_url.as_ref().map(|u| u.value()).transpose()?,
        after: a.after_seconds as f64,
        database_backup: a.database_backup,
        http,
    }))
}

/// Refuses a request whose protocol versions this service does not speak.
async fn versions(request: Request, next: Next) -> Response {
    if let Some(v) = request
        .headers()
        .get(drive_protocol::headers::PROTOCOL)
        .and_then(|v| v.to_str().ok())
    {
        let ok = v
            .split(',')
            .filter_map(|p| p.trim().parse::<u32>().ok())
            .any(|p| drive_protocol::PROTOCOL_VERSIONS.contains(&p));
        if !ok {
            return Problem::new(
                StatusCode::BAD_REQUEST,
                "unsupportedVersion",
                "this service speaks none of the protocol versions of the client",
            )
            .with(serde_json::json!({"minimumVersion": 1, "versions": drive_protocol::PROTOCOL_VERSIONS}))
            .into_response();
        }
    }
    next.run(request).await
}

/// The largest body of an operation that carries identifiers and numbers.
const SMALL_BODY: usize = 1024 * 1024;
/// The largest body of an operation that lists versions or segments.
const LIST_BODY: usize = 8 * 1024 * 1024;
/// The largest body of an operation that carries signed records.
const RECORD_BODY: usize = 64 * 1024 * 1024;

/// Refuses a request without an account session, or without the headers of
/// a device signature of now, before its body is read: a stranger never makes
/// the service hold a body. The signature itself covers the body, so the
/// operation checks it.
async fn signed_in(State(state): State<SharedState>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let known = async {
        let account = state.oidc.account(headers).await?;
        auth::DeviceClaim::from_headers(headers)?
            .timely(now(), state.limits.signature_skew_seconds)?;
        Ok::<_, Problem>(account)
    }
    .await;
    match known {
        Ok(account) => auth::SIGNED_IN.scope(account, next.run(request)).await,
        Err(problem) => {
            // The answer goes out at once. What the client still sends is
            // thrown away for a while, since a connection that closes under
            // a client that writes can lose the answer.
            let mut rest = request.into_body().into_data_stream();
            tokio::spawn(tokio::time::timeout(Duration::from_secs(60), async move {
                while let Some(Ok(_)) = rest.next().await {}
            }));
            problem.into_response()
        }
    }
}

/// An operation that this service does not have is never the page of the
/// browser client.
async fn unknown() -> Problem {
    Problem::new(
        StatusCode::NOT_FOUND,
        "unknownOperation",
        "this service has no operation at this path",
    )
}

/// Gives the refusals of the framework, such as an unserved method or a body
/// that is too large, the form of every other problem.
async fn refusals(request: Request, next: Next) -> Response {
    let answer = next.run(request).await;
    let status = answer.status();
    let named = answer
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|t| t == problem::CONTENT_TYPE);
    if named || !(status.is_client_error() || status.is_server_error()) {
        return answer;
    }
    let (head, body) = answer.into_parts();
    let problem = match status {
        StatusCode::METHOD_NOT_ALLOWED => Problem::new(
            status,
            "methodNotAllowed",
            "this operation does not serve the method",
        ),
        StatusCode::PAYLOAD_TOO_LARGE => Problem::new(
            status,
            "bodyTooLarge",
            "the body is larger than this operation accepts",
        ),
        s if s.is_client_error() => {
            let text = axum::body::to_bytes(body, 1024).await.unwrap_or_default();
            let text = String::from_utf8_lossy(&text);
            let said = if text.is_empty() {
                "the request does not parse".to_string()
            } else {
                text.into_owned()
            };
            Problem::new(status, "badRequest", said)
        }
        _ => Problem::internal(format!("an answer with status {status} without a problem")),
    };
    let mut answer = problem.into_response();
    if let Some(allow) = head.headers.get(header::ALLOW) {
        answer.headers_mut().insert(header::ALLOW, allow.clone());
    }
    answer
}

/// The commit that this service was built from.
pub const COMMIT: &str = match option_env!("DRIVE_COMMIT") {
    Some(c) if !c.is_empty() => c,
    _ => "unknown",
};

/// The protocol versions, and for a signed-in client also which service this
/// is and how many vaults the account has.
async fn protocol(
    State(state): State<SharedState>,
    headers: axum::http::HeaderMap,
) -> Json<drive_protocol::ProtocolInfo> {
    let mut info = drive_protocol::ProtocolInfo {
        versions: drive_protocol::PROTOCOL_VERSIONS.to_vec(),
        service: None,
        vaults: None,
    };
    if let Ok(account) = state.oidc.account(&headers).await {
        info.service = Some(COMMIT.into());
        info.vaults =
            sqlx::query_scalar("SELECT count(*) FROM vaults WHERE account = $1 AND NOT shared")
                .bind(&account.key)
                .fetch_one(&state.db)
                .await
                .ok();
    }
    Json(info)
}

/// The schema of the version of this prefix, for programs that speak it.
async fn schema() -> impl IntoResponse {
    let text = drive_protocol::SCHEMAS
        .iter()
        .find(|(v, _)| *v == 1)
        .map_or("", |(_, text)| *text);
    ([("content-type", "application/json")], text)
}

async fn database_answers(state: &AppState) -> bool {
    let ask = sqlx::query("SELECT 1").execute(&state.db);
    matches!(
        tokio::time::timeout(Duration::from_secs(2), ask).await,
        Ok(Ok(_))
    )
}

fn answer(ok: bool, body: serde_json::Value) -> Response {
    let status = if ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(body)).into_response()
}

/// Whether this process can serve requests. The storage takes no part: a
/// restart of the service brings no disk back.
async fn ready(State(state): State<SharedState>) -> Response {
    let database = database_answers(&state).await;
    answer(database, serde_json::json!({ "database": database }))
}

/// The whole deployment, for people and monitors. It fails for the database
/// and for the storage that uploads and publication need; a copy that is
/// away is named, no more. The answers are those that the watch of the
/// targets last got, so this never waits for a storage. Whoever asks through
/// the proxy learns no names: those are for the operator on the server.
async fn health(State(state): State<SharedState>, headers: axum::http::HeaderMap) -> Response {
    let database = database_answers(&state).await;
    // In the order of the configuration.
    let mut targets: Vec<(String, bool)> = Vec::new();
    let mut degraded = Vec::new();
    let stalled = state.stalled();
    let mut healthy = database && stalled.is_empty();
    let answers = state.answers.lock().expect("answers").clone();
    for (t, replica) in state.targets.iter().zip(&state.replica) {
        let id = t.target_id();
        let ok = answers
            .get(id)
            .is_some_and(|(at, problem)| problem.is_none() && at.elapsed().as_secs() < 300);
        targets.push((id.into(), ok));
        if !ok && *replica {
            degraded.push(id);
        }
        healthy &= ok || *replica;
    }
    let said = |ok: bool| if ok { "ok" } else { "failing" };
    let storage = targets
        .iter()
        .zip(&state.replica)
        .all(|((_, ok), replica)| *ok || *replica);
    let mut body = serde_json::json!({
        "healthy": healthy, "database": said(database), "storage": said(storage),
        "copies": said(degraded.is_empty())
    });
    if !headers.contains_key("x-forwarded-for") {
        body = serde_json::json!({
            "healthy": healthy, "database": database,
            "targets": targets.into_iter().collect::<HashMap<_, _>>(), "degraded": degraded,
            "stalled": stalled, "commit": COMMIT
        });
    }
    answer(healthy, body)
}

pub fn router(state: SharedState) -> Router {
    let segment_limit = drive_archive::crypto::MAX_SEGMENT_CIPHERTEXT + 2 * 65536;
    let records = || DefaultBodyLimit::max(RECORD_BODY);
    let lists = || DefaultBodyLimit::max(LIST_BODY);
    let signed = Router::new()
        .route("/vaults", post(catalog::create_vault).layer(records()))
        .route("/vaults/{vault}/head", get(catalog::get_head))
        .route("/vaults/{vault}/revisions", get(catalog::get_revisions))
        .route("/vaults/{vault}/records", post(catalog::get_records))
        .route(
            "/vaults/{vault}/reservations",
            post(catalog::reserve).layer(lists()),
        )
        .route(
            "/vaults/{vault}/commits",
            post(catalog::commit).layer(records()),
        )
        .route(
            "/vaults/{vault}/commits/{operation}",
            get(catalog::commit_status),
        )
        .route("/vaults/{vault}/coverage", get(replicate::get_coverage))
        .route("/vaults/{vault}/usage", get(transfer::get_usage))
        .route(
            "/vaults/{vault}/record-uploads",
            post(records::put_record).layer(records()),
        )
        .route("/vaults/{vault}/jobs", post(jobs::create_job))
        .route("/vaults/{vault}/jobs/offers", get(jobs::list_offers))
        .route("/jobs/{job}/lease", post(jobs::claim_lease))
        .route("/jobs/{job}/lease/renew", post(jobs::renew_lease))
        .route(
            "/jobs/{job}/result",
            post(jobs::submit_result).layer(records()),
        )
        .route("/jobs/{job}/fail", post(jobs::fail_job))
        .route("/jobs/{job}/release", post(jobs::release_lease))
        .route(
            "/vaults/{vault}/conversions",
            get(conversions::describe).post(conversions::start),
        )
        .route(
            "/vaults/{vault}/conversions/{conversion}/runs/{run}/pieces/{piece}",
            get(conversions::piece),
        )
        .route(
            "/vaults/{vault}/conversions/{conversion}",
            delete(conversions::end),
        )
        .route("/vaults/{vault}/fetcher", get(fetches::describe))
        .route("/vaults/{vault}/fetcher/looks", post(fetches::look))
        .route(
            "/vaults/{vault}/fetches",
            get(fetches::list).post(fetches::start).layer(records()),
        )
        .route("/vaults/{vault}/fetches/{fetch}", delete(fetches::end))
        .route("/vaults/{vault}/fetches/{fetch}/take", post(fetches::take))
        .route(
            "/vaults/{vault}/fetches/{fetch}/files/{file}",
            get(fetches::facts),
        )
        .route("/vaults/{vault}/workers", get(workers::list))
        .route(
            "/vaults/{vault}/workers/{device}/{kind}",
            put(workers::put_note),
        )
        .route(
            "/vaults/{vault}/sidecars",
            get(jobs::get_sidecars)
                .post(jobs::publish_sidecars)
                .layer(records()),
        )
        .route("/vaults/{vault}/sidecars/{digest}", get(jobs::get_sidecar))
        .route("/vaults/{vault}/fragments", get(jobs::list_fragments))
        .route(
            "/vaults/{vault}/derivative-drops",
            post(jobs::drop_derivatives).layer(lists()),
        )
        .route(
            "/vaults/{vault}/deletion-plans",
            post(gc::submit_plan).get(gc::list_plans).layer(records()),
        )
        .route(
            "/vaults/{vault}/deletion-plans/{plan}/cancel",
            post(gc::cancel_plan),
        )
        .route(
            "/vaults/{vault}/coverage/confirmations",
            post(replicate::confirm_coverage),
        )
        .route(
            "/vaults/{vault}/uploads",
            post(transfer::start_upload).layer(lists()),
        )
        .route(
            "/vaults/{vault}/objects/{object}",
            get(transfer::read_range),
        )
        .route(
            "/uploads/{session}/segments/{index}",
            put(transfer::put_segment)
                .layer(DefaultBodyLimit::max(segment_limit))
                .layer(middleware::from_fn_with_state(
                    state.clone(),
                    transfer::within_budget,
                )),
        )
        .route(
            "/vaults/{vault}/members",
            get(members::list).post(members::invite),
        )
        .route(
            "/vaults/{vault}/members/{member}/remove",
            post(members::remove),
        )
        .route("/pairings", post(devices::create_pairing))
        .route("/pairings/{request}", get(devices::get_pairing))
        .route(
            "/pairings/{request}/decision",
            post(devices::decide_pairing),
        )
        .route("/vaults/{vault}/pairings", get(devices::list_pairings))
        .route(
            "/vaults/{vault}/key-envelopes",
            get(records::get_key_envelopes),
        )
        .route(
            "/vaults/{vault}/envelopes",
            get(devices::get_envelopes).post(devices::put_envelopes),
        )
        .route("/vaults/{vault}/devices", get(devices::list_devices))
        .route("/uploads/{session}/receipts", get(transfer::query_receipts))
        .route(
            "/uploads/{session}/manifest",
            post(transfer::put_manifest).layer(records()),
        )
        .route("/uploads/{session}/cancel", post(transfer::cancel_upload))
        .route(
            "/uploads/{session}/preview",
            put(pending::put).delete(pending::discard),
        )
        .route("/vaults/{vault}/pending-previews", get(pending::list))
        .layer(DefaultBodyLimit::max(SMALL_BODY))
        .layer(middleware::from_fn_with_state(state.clone(), signed_in));
    let v1 = Router::new()
        .merge(web::routes())
        .route("/protocol", get(protocol))
        .route("/schema", get(schema))
        .route(
            "/conversion-objects/{ticket}/{object}",
            get(conversions::object),
        )
        // For the fetcher, which has a ticket for one download.
        .route(
            "/fetch-objects/{ticket}/{file}/segments/{index}",
            put(fetches::put_segment)
                .layer(DefaultBodyLimit::max(segment_limit))
                .layer(middleware::from_fn_with_state(
                    state.clone(),
                    transfer::within_budget,
                )),
        )
        .route(
            "/fetch-objects/{ticket}/source/{object}",
            get(fetches::source),
        )
        .route(
            "/fetch-objects/{ticket}/{file}/facts",
            post(fetches::put_facts).layer(records()),
        )
        .route(
            "/fetch-objects/{ticket}/news",
            post(fetches::news).layer(DefaultBodyLimit::max(4096)),
        )
        // Asked before the vault and its first device exist. It checks the
        // account itself, and it has no body.
        .route("/storage", get(catalog::get_storage))
        // What an account does before it has a device in the vault.
        .merge(
            Router::new()
                .route("/memberships", get(members::memberships))
                .route("/invitations/accept", post(members::accept))
                .route("/vaults/{vault}/leave", post(members::leave))
                .layer(DefaultBodyLimit::max(4096)),
        )
        .merge(
            Router::new()
                .route("/account", get(accounts::get_account))
                .route("/account/accept", post(accounts::accept))
                .route("/account/close", post(accounts::close_own))
                .route("/account/reopen", post(accounts::reopen_own))
                .route(
                    "/account/storage",
                    put(customer::set_storage).delete(customer::remove_storage),
                )
                .route("/account/records", get(dataexport::get_records))
                .route("/account/exports/{vault}", get(dataexport::list))
                .route("/account/exports/{vault}/file", get(dataexport::read))
                .route("/admin/{section}", get(console::get_section))
                .route("/admin/invitations", post(console::invite))
                .route(
                    "/admin/invitations/{invitation}/withdraw",
                    post(console::withdraw),
                )
                .route("/admin/accounts/{account}/{action}", post(console::change))
                .layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .merge(signed)
        .fallback(unknown)
        .layer(middleware::from_fn(refusals))
        .layer(middleware::from_fn(versions));
    Router::new()
        .nest(drive_protocol::PREFIX, v1)
        // The nested routes do not see the bare prefix with its slash.
        .route(
            &format!("{}/", drive_protocol::PREFIX),
            axum::routing::any(unknown),
        )
        .route("/healthz", get(health))
        .route("/readyz", get(ready))
        .merge(web::sign_in_routes())
        .layer(middleware::from_fn(arrival))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            metrics::count,
        ))
        .with_state(state)
}

/// Notes when a request arrived, before its body is read.
async fn arrival(request: Request, next: Next) -> Response {
    auth::ARRIVED.scope(now(), next.run(request)).await
}

/// How long an ended pairing or reservation stays.
const ENDED_DAYS: i32 = 30;

/// Deletes ended web sessions, pairings that nobody approved and finished
/// reservations. An approved pairing keeps the keys of its device, and the
/// result of a commit is with its revision.
async fn forget_ended(state: &AppState) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM web_sessions WHERE last_seen < now() - make_interval(secs => $1) \
         OR created_at < now() - make_interval(secs => $2)",
    )
    .bind(state.limits.web_idle_seconds as f64)
    .bind(state.limits.web_absolute_seconds as f64)
    .execute(&state.db)
    .await?;
    for sql in [
        "DELETE FROM pairings WHERE state <> 'approved' \
         AND expires_at < now() - make_interval(days => $1)",
        "DELETE FROM reservations WHERE state <> 'active' \
         AND expires_at < now() - make_interval(days => $1)",
    ] {
        sqlx::query(sql).bind(ENDED_DAYS).execute(&state.db).await?;
    }
    Ok(())
}

/// Removes what ran out: nonces and unknown vaults once a minute, rows of
/// the database once an hour, and unfinished files at the start and once a
/// day.
async fn tidy(state: SharedState) {
    let mut minute = 0u64;
    loop {
        state.begin_round("tidy");
        state.vaults.forget_unknown();
        if let Err(e) = auth::forget_nonces(&state.db).await {
            tracing::warn!("old nonces: {e}");
        }
        if minute.is_multiple_of(60) {
            if let Err(e) = forget_ended(&state).await {
                tracing::warn!("ended sessions and requests: {e}");
            }
        }
        if minute.is_multiple_of(24 * 60) {
            for t in &state.targets {
                match t.sweep().await {
                    Ok(0) => {}
                    Ok(n) => {
                        tracing::warn!("target {}: removed {n} unfinished files", t.target_id());
                    }
                    Err(e) => tracing::warn!("unfinished files: {e}"),
                }
            }
        }
        minute += 1;
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

/// Runs a background loop for as long as the process lives. A panic ends one
/// task, not the loop: it is logged, and the loop starts again.
fn keep_running<F>(state: &SharedState, name: &'static str, work: fn(SharedState) -> F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let state = state.clone();
    state.round(name);
    tokio::spawn(async move {
        while let Err(e) = tokio::spawn(work(state.clone())).await {
            tracing::error!("the background work \"{name}\" broke and starts again: {e}");
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        // It ended because this deployment has nothing for it.
        state.rounds.lock().expect("rounds").remove(name);
    });
}

/// Serves until the process ends.
pub async fn serve(config: Config) -> Result<(), String> {
    tracing::info!("drive-service, commit {COMMIT}");
    let state = open(&config).await?;
    if let Err(e) = reconcile(&state).await {
        // The container starts the service again and again. Each try keeps
        // the watch going, so that the owner hears of the storage.
        health::round(&state, &mut health::Database::default()).await;
        return Err(e);
    }
    keep_running(&state, "export", export::worker);
    keep_running(&state, "customers", customer::worker);
    keep_running(&state, "replicate", replicate::worker);
    keep_running(&state, "plans", gc::worker);
    keep_running(&state, "staging", gc::staging_worker);
    keep_running(&state, "check", check::worker);
    keep_running(&state, "health", health::worker);
    keep_running(&state, "tidy", tidy);
    if let Some(m) = &config.metrics {
        tokio::spawn(metrics::serve(state.clone(), m.listen.clone()));
    }
    let listener = tokio::net::TcpListener::bind(&config.listen)
        .await
        .map_err(|e| format!("cannot listen on {}: {e}", config.listen))?;
    tracing::info!("listening on {}", config.listen);
    let app = web::with_client(router(state), &config)?;
    let serving = axum::serve(listener, app).with_graceful_shutdown(asked_to_stop());
    tokio::select! {
        r = async { serving.await } => r.map_err(|e| e.to_string()),
        // Requests get some time to end. What they leave open is safe:
        // clients and jobs reconcile after any stop.
        () = async {
            asked_to_stop().await;
            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
        } => Ok(()),
    }
}

/// Ends when the system asks the process to stop.
async fn asked_to_stop() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).expect("a signal handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
