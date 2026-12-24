//! The service of the drive. It manages ciphertext, quotas, authorization
//! and coordination for clients, and never holds a key that decrypts
//! content, names or previews.
//!
//! This build has the relay route, publication with its export to the
//! recovery roots, the relay of device pairing, and the storage adapter
//! for server-local disks and S3.

pub mod auth;
pub mod catalog;
pub mod check;
pub mod config;
pub mod db;
pub mod devices;
pub mod export;
pub mod fault;
pub mod gc;
pub mod health;
pub mod jobs;
pub mod problem;
pub mod records;
pub mod replicate;
pub mod restored;
pub mod storage;
pub mod transfer;
pub mod vaults;
pub mod web;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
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

    pub async fn settled(&self, session: Id, limit: Duration) {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let notified = self.changed.notified();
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
    /// For each target, whether it is an asynchronous replica.
    pub replica: Vec<bool>,
    /// The recovery roots of publication: every target that is not a
    /// replica, the primary first.
    pub roots: Vec<Arc<dyn StorageAdapter>>,
    pub replicate_notify: Notify,
    pub limits: Limits,
    pub web: Option<config::Web>,
    pub vaults: vaults::Vaults,
    pub export_notify: Notify,
    /// Tells the commits that wait that a revision became visible.
    pub visible_notify: Notify,
    /// The relay buffer budget, in KiB permits.
    pub budget: Semaphore,
    pub writes: Writes,
    pub alerts: Option<Alerts>,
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

    /// Notes that a background loop is alive: at each round, and within a
    /// long one at each step.
    pub fn round(&self, name: &'static str) {
        let mut rounds = self.rounds.lock().expect("rounds");
        rounds.insert(name, std::time::Instant::now());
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
    let marked = config
        .targets
        .iter()
        .map(|t| Ok(Arc::new(storage::open(t)?)))
        .collect::<Result<Vec<_>, String>>()?;
    let targets: Vec<Arc<dyn StorageAdapter>> = marked
        .iter()
        .map(|t| t.clone() as Arc<dyn StorageAdapter>)
        .collect();
    let replica: Vec<bool> = config.targets.iter().map(|t| t.replica()).collect();
    let roots = targets
        .iter()
        .zip(&replica)
        .filter(|(_, r)| !**r)
        .map(|(t, _)| t.clone())
        .collect();
    let budget = (config.limits.transfer_budget_bytes / 1024).max(1) as usize;
    let alerts = alerts(config)?;
    Ok(Arc::new(AppState {
        oidc: auth::Oidc::new(config.identity.clone(), db.clone(), &config.limits),
        db,
        targets,
        marked,
        answers: Mutex::default(),
        rounds: Mutex::default(),
        replica,
        roots,
        replicate_notify: Notify::new(),
        limits: config.limits.clone(),
        web: config.web.clone(),
        vaults: vaults::Vaults::default(),
        export_notify: Notify::new(),
        visible_notify: Notify::new(),
        budget: Semaphore::new(budget.min(Semaphore::MAX_PERMITS)),
        writes: Writes::default(),
        alerts,
    }))
}

/// Brings the database and the storage together before any write.
async fn reconcile(state: &SharedState) -> Result<(), String> {
    for at in 0..state.marked.len() {
        // The rest of the start says whether it can do without the target.
        if let Err(e) = health::take_into_use(state, at).await {
            tracing::warn!("{e}");
        }
    }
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
    Problem::not_found()
}

async fn protocol() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "versions": drive_protocol::PROTOCOL_VERSIONS }))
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
/// targets last got, so this never waits for a storage.
async fn health(State(state): State<SharedState>) -> Response {
    let database = database_answers(&state).await;
    let mut targets = serde_json::Map::new();
    let mut degraded = Vec::new();
    let stalled = state.stalled();
    let mut healthy = database && stalled.is_empty();
    let answers = state.answers.lock().expect("answers").clone();
    for (t, replica) in state.targets.iter().zip(&state.replica) {
        let id = t.target_id();
        let ok = answers
            .get(id)
            .is_some_and(|(at, problem)| problem.is_none() && at.elapsed().as_secs() < 300);
        targets.insert(id.into(), ok.into());
        if !ok && *replica {
            degraded.push(id);
        }
        healthy &= ok || *replica;
    }
    let body = serde_json::json!({
        "database": database, "targets": targets, "degraded": degraded, "stalled": stalled
    });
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
        .route(
            "/vaults/{vault}/sidecars",
            get(jobs::get_sidecars)
                .post(jobs::publish_sidecars)
                .layer(records()),
        )
        .route("/vaults/{vault}/sidecars/{digest}", get(jobs::get_sidecar))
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
            put(transfer::put_segment).layer(DefaultBodyLimit::max(segment_limit)),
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
        .layer(DefaultBodyLimit::max(SMALL_BODY))
        .layer(middleware::from_fn_with_state(state.clone(), signed_in));
    let v1 = Router::new()
        .merge(web::routes())
        .route("/protocol", get(protocol))
        // Asked before the vault and its first device exist. It checks the
        // account itself, and it has no body.
        .route("/storage", get(catalog::get_storage))
        .merge(signed)
        .fallback(unknown)
        .layer(middleware::from_fn(versions));
    Router::new()
        .nest(drive_protocol::PREFIX, v1)
        .route("/healthz", get(health))
        .route("/readyz", get(ready))
        .merge(web::sign_in_routes())
        .layer(middleware::from_fn(arrival))
        .with_state(state)
}

/// Notes when a request arrived, before its body is read.
async fn arrival(request: Request, next: Next) -> Response {
    auth::ARRIVED.scope(now(), next.run(request)).await
}

/// Removes what ran out, once a minute.
async fn tidy(state: SharedState) {
    loop {
        state.round("tidy");
        if let Err(e) = auth::forget_nonces(&state.db).await {
            tracing::warn!("old nonces: {e}");
        }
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
    let state = open(&config).await?;
    if let Err(e) = reconcile(&state).await {
        // The container starts the service again and again. Each try keeps
        // the watch going, so that the owner hears of the storage.
        health::round(&state, &mut health::Database::default()).await;
        return Err(e);
    }
    keep_running(&state, "export", export::worker);
    keep_running(&state, "replicate", replicate::worker);
    keep_running(&state, "plans", gc::worker);
    keep_running(&state, "staging", gc::staging_worker);
    keep_running(&state, "check", check::worker);
    keep_running(&state, "health", health::worker);
    keep_running(&state, "tidy", tidy);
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
