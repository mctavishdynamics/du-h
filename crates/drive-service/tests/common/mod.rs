#![allow(dead_code)]
//! The test world of the service: a real PostgreSQL, a mock identity
//! provider and the service as a child process. The tests need
//! `DRIVE_TEST_DATABASE_URL`, a database server that may create databases;
//! `cargo xtask test-setup` starts one. Each test uses a fresh database and
//! drops it at its end, unless `DRIVE_TEST_KEEP=1`. A mock identity provider
//! signs the account sessions.

pub mod desk;
pub mod pair;
pub mod screen;
pub mod site;

pub mod schema;

use std::fs;
use std::net::TcpListener as StdListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_archive::crypto::SigningKey;
use drive_archive::model::{OpKind, Operation};
use drive_archive::Id;
use drive_client::{create_vault, Session};
use drive_remote::{Backoff, Failure, RemoteStore, VaultStore};
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde_json::json;

pub const AUDIENCE: &str = "drive-test";

/// How long a test waits for what has to happen. A busy computer takes its
/// time, and a wait that succeeds ends at once.
const PATIENCE: Duration = Duration::from_secs(90);

/// Waits until something is so. Between an action and its check no other wait
/// is right: a fixed time is too short on a busy computer and lost on a free
/// one. `scripts/conformance.sh` finds a sleep in any other place.
#[track_caller]
pub fn until(what: &str, mut done: impl FnMut() -> bool) {
    until_ok(what, || if done() { Ok(()) } else { Err("") })
}

/// Waits for a value. The panic shows the last error, which says what there
/// was instead.
#[track_caller]
pub fn until_ok<T, E: std::fmt::Display>(what: &str, look: impl FnMut() -> Result<T, E>) -> T {
    until_within(PATIENCE, what, look)
}

/// As `until_ok`, for work that takes a computer longer.
#[track_caller]
pub fn until_within<T, E: std::fmt::Display>(
    patience: Duration,
    what: &str,
    mut look: impl FnMut() -> Result<T, E>,
) -> T {
    let end = Instant::now() + patience;
    loop {
        match look() {
            Ok(found) => return found,
            Err(e) if Instant::now() > end => panic!("never: {what}: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

/// Lets time pass that is itself part of a test: what a slow server or a
/// person takes, or the time over which something is measured. It is no wait
/// for something to happen, nor a proof that nothing did.
pub fn lasts(time: Duration) {
    std::thread::sleep(time);
}

/// How often the work `name` of a service or a daemon was noted in `file`.
fn noted(file: &Path, name: &str) -> usize {
    let text = fs::read_to_string(file).unwrap_or_default();
    text.lines().filter(|l| *l == name).count()
}

/// Waits until this many whole rounds began and ended from now on. A test
/// that nothing happens needs it: else it also passes when nothing ran.
#[track_caller]
pub fn whole_rounds(file: &Path, name: &str, rounds: usize) {
    // The next note can end a round that runs already.
    let want = noted(file, name) + rounds + 1;
    until(&format!("{rounds} rounds of {name}"), || {
        noted(file, name) >= want
    });
}

/// A test that lacks what it needs did not pass. It fails and says why;
/// only `DRIVE_TEST_ALLOW_SKIP=1` leaves it out, and `scripts/test-parallel.sh`
/// shows the line.
#[track_caller]
pub fn skip(why: &str) {
    assert!(
        std::env::var("DRIVE_TEST_ALLOW_SKIP").is_ok_and(|v| v == "1"),
        "this test cannot run: {why}. See `cargo xtask test-setup`, or set DRIVE_TEST_ALLOW_SKIP=1 to leave such tests out"
    );
    eprintln!("skipped: {why}");
}

pub fn admin_url() -> Option<String> {
    std::env::var("DRIVE_TEST_DATABASE_URL").ok()
}

/// A fresh database on the test server.
pub fn fresh_database(rt: &tokio::runtime::Runtime, admin: &str) -> String {
    let name = format!("drive_test_{}", Id::random().hex());
    static SWEEP: std::sync::Once = std::sync::Once::new();
    SWEEP.call_once(|| rt.block_on(sweep(admin)));
    rt.block_on(async {
        let pool = sqlx::PgPool::connect(admin).await.expect("test database");
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&pool)
            .await
            .expect("create database");
    });
    let base = admin.rsplit_once('/').expect("a database URL").0;
    format!("{base}/{name}")
}

/// Drops some of the databases that killed tests left more than a day ago.
/// Another test process may do the same, so a failure means nothing.
async fn sweep(admin: &str) {
    let Ok(pool) = sqlx::PgPool::connect(admin).await else {
        return;
    };
    let old: Vec<String> = sqlx::query_scalar(
        "SELECT datname::text FROM pg_database d WHERE datname LIKE 'drive\\_test\\_%' \
           AND (pg_stat_file('base/' || oid || '/PG_VERSION', true)).modification < now() - interval '1 day' \
           AND NOT EXISTS (SELECT 1 FROM pg_stat_activity a WHERE a.datname = d.datname) \
         ORDER BY oid LIMIT 20",
    )
    .fetch_all(&pool)
    .await
    .unwrap_or_default();
    for name in old {
        let drop = format!("DROP DATABASE IF EXISTS {name}");
        let _ = sqlx::query(sqlx::AssertSqlSafe(drop)).execute(&pool).await;
    }
}

/// An identity provider that serves one Ed25519 key and signs tokens.
pub struct Idp {
    pub issuer: String,
    pub key: SigningKey,
    /// What it answers when asked for its keys: 0 its key, 1 no key, 2 an
    /// error.
    pub keys: Arc<std::sync::atomic::AtomicUsize>,
    /// How often it was asked for its keys, and for its addresses.
    pub asked: Arc<[std::sync::atomic::AtomicUsize; 2]>,
}

impl Idp {
    pub fn start(rt: &tokio::runtime::Runtime) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let key = SigningKey::generate();
        let listener = StdListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let x = base64_url(&key.public());
        let jwks = json!({"keys": [{"kty": "OKP", "crv": "Ed25519", "x": x, "kid": "k1", "alg": "EdDSA", "use": "sig"}]});
        let issuer = format!("http://{addr}");
        let flow = signin::routes(issuer.clone(), SigningKey::from_seed(&key.seed()));
        let keys = Arc::new(AtomicUsize::new(0));
        let asked = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
        let (answer, counted, discovered) = (keys.clone(), asked.clone(), asked.clone());
        rt.spawn(async move {
            let app = flow.route(
                "/jwks",
                axum::routing::get(move || {
                    counted[0].fetch_add(1, Ordering::SeqCst);
                    let j = match answer.load(Ordering::SeqCst) {
                        0 => Ok(jwks.clone()),
                        1 => Ok(json!({"keys": []})),
                        _ => Err(axum::http::StatusCode::INTERNAL_SERVER_ERROR),
                    };
                    async move { j.map(axum::Json) }
                }),
            );
            let app = app.layer(axum::middleware::from_fn(
                move |r: axum::extract::Request, next: axum::middleware::Next| {
                    if r.uri().path().starts_with("/.well-known/") {
                        discovered[1].fetch_add(1, Ordering::SeqCst);
                    }
                    next.run(r)
                },
            ));
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            issuer,
            key,
            keys,
            asked,
        }
    }

    pub fn token(&self, subject: &str) -> String {
        issue(&self.issuer, &self.key, subject, AUDIENCE, 3600, None)
    }

    /// A session that was good until an hour ago.
    pub fn ended_token(&self, subject: &str) -> String {
        issue(&self.issuer, &self.key, subject, AUDIENCE, -3600, None)
    }

    /// A token with exactly these claims.
    pub fn sign(&self, claims: &serde_json::Value) -> String {
        sign(&self.key, claims)
    }
}

/// A signed session of the test identity provider.
fn issue(
    issuer: &str,
    key: &SigningKey,
    subject: &str,
    audience: &str,
    seconds: i64,
    nonce: Option<&str>,
) -> String {
    let now = drive_service::now();
    let mut claims = json!({"iss": issuer, "sub": subject, "aud": audience, "iat": now, "exp": now as i64 + seconds});
    if let Some(n) = nonce {
        claims["nonce"] = json!(n);
    }
    sign(key, &claims)
}

fn sign(key: &SigningKey, claims: &serde_json::Value) -> String {
    // PKCS#8 v1 of an Ed25519 seed.
    let mut der = hex::decode("302e020100300506032b657004220420").unwrap();
    der.extend_from_slice(&*key.seed());
    let mut header = Header::new(Algorithm::EdDSA);
    header.kid = Some("k1".into());
    encode(&header, claims, &EncodingKey::from_ed_der(&der)).unwrap()
}

/// The authorization code flow with PKCE for two clients: the service
/// itself (`drive-web`, with a secret) and the desktop (`drive-desktop`,
/// public, loopback redirect, rotating refresh tokens). It signs in the
/// owner at once and checks what a provider checks.
mod signin {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use axum::extract::{Form, Path, Query, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Redirect, Response};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use drive_archive::crypto::SigningKey;
    use serde_json::json;
    use sha2::Digest;

    type Params = HashMap<String, String>;
    struct Provider {
        issuer: String,
        key: SigningKey,
        codes: Mutex<HashMap<String, Params>>,
        refresh: Mutex<HashMap<String, u64>>,
    }

    pub fn routes(issuer: String, key: SigningKey) -> Router {
        let p = Arc::new(Provider {
            issuer,
            key,
            codes: Mutex::default(),
            refresh: Mutex::default(),
        });
        Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/authorize", get(authorize))
            .route("/as/{who}", get(become_))
            .route("/token", post(token))
            .route("/revoke", post(revoke))
            .with_state(p)
    }

    async fn discovery(State(p): State<Arc<Provider>>) -> Response {
        let i = &p.issuer;
        Json(
            json!({"issuer": i, "authorization_endpoint": format!("{i}/authorize"),
                    "token_endpoint": format!("{i}/token"),
                    "revocation_endpoint": format!("{i}/revoke"), "jwks_uri": format!("{i}/jwks")}),
        )
        .into_response()
    }

    /// The browser signs in as this person from now on.
    async fn become_(Path(who): Path<String>) -> Response {
        let cookie = format!("who={who}; Path=/");
        ([("set-cookie", cookie)], "signed in at the provider").into_response()
    }

    async fn authorize(
        State(p): State<Arc<Provider>>,
        headers: HeaderMap,
        Query(mut q): Query<Params>,
    ) -> Response {
        let cookies = headers.get("cookie").and_then(|c| c.to_str().ok());
        let who = cookies
            .into_iter()
            .flat_map(|c| c.split("; "))
            .find_map(|c| c.strip_prefix("who="));
        q.insert("who".into(), who.unwrap_or("owner").into());
        let known = match q["client_id"].as_str() {
            "drive-web" => q["redirect_uri"].ends_with("/auth/callback"),
            "drive-desktop" => {
                q["redirect_uri"].starts_with("http://127.0.0.1:")
                    && q["redirect_uri"].ends_with("/callback")
            }
            _ => false,
        };
        if !known || q["response_type"] != "code" || q["code_challenge_method"] != "S256" {
            return StatusCode::BAD_REQUEST.into_response();
        }
        let code = drive_archive::Id::random().hex();
        let to = format!("{}?code={code}&state={}", q["redirect_uri"], q["state"]);
        p.codes.lock().unwrap().insert(code, q);
        Redirect::to(&to).into_response()
    }

    fn refused() -> Response {
        // As most providers do, with words for people beside the code.
        let e = Json(json!({"error": "invalid_grant", "error_description": "Token is not active"}));
        (StatusCode::BAD_REQUEST, e).into_response()
    }

    async fn revoke(State(p): State<Arc<Provider>>, Form(f): Form<Params>) -> StatusCode {
        p.refresh.lock().unwrap().remove(&f["token"]);
        StatusCode::OK
    }

    async fn token(State(p): State<Arc<Provider>>, Form(f): Form<Params>) -> Response {
        let client = f["client_id"].clone();
        let mut nonce = None;
        let mut who = "owner".to_string();
        let mut turn = 0;
        if f["grant_type"] == "refresh_token" {
            // Each refresh token works once.
            match p.refresh.lock().unwrap().remove(&f["refresh_token"]) {
                Some(n) => turn = n + 1,
                None => return refused(),
            }
        } else {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
            let asked = p.codes.lock().unwrap().remove(&f["code"]);
            let digest = sha2::Sha256::digest(f["code_verifier"].as_bytes());
            let good = asked.filter(|q| {
                q["client_id"] == client
                    && q["redirect_uri"] == f["redirect_uri"]
                    && q["code_challenge"] == b64.encode(digest)
                    && (client != "drive-web"
                        || f.get("client_secret").map(String::as_str) == Some("web secret"))
            });
            match good {
                Some(q) => {
                    nonce = Some(q["nonce"].clone());
                    who = q["who"].clone();
                }
                None => return refused(),
            }
        }
        let id = super::issue(&p.issuer, &p.key, &who, &client, 3600, nonce.as_deref());
        if client == "drive-web" {
            return Json(json!({"id_token": id, "access_token": "opaque"})).into_response();
        }
        // The first token of a desktop is short, so that a test sees the
        // renewal.
        let seconds = if turn == 0 { 60 } else { 3600 };
        let access = super::issue(&p.issuer, &p.key, "owner", super::AUDIENCE, seconds, None);
        let next = drive_archive::Id::random().hex();
        p.refresh.lock().unwrap().insert(next.clone(), turn);
        Json(json!({"id_token": id, "access_token": access, "refresh_token": next})).into_response()
    }
}

pub fn base64_url(bytes: &[u8]) -> String {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn config_text(listen: &str, db: &str, idp: &Idp, root: &Path) -> String {
    config_with_targets(
        listen,
        db,
        idp,
        &format!(
            "[[targets]]\nkind = \"server-local\"\nid = \"local-1\"\nroot = \"{}\"\n",
            root.display()
        ),
    )
}

pub fn config_with_targets(listen: &str, db: &str, idp: &Idp, targets: &str) -> String {
    format!(
        "listen = \"{listen}\"\ndatabase = \"{db}\"\n\n[identity]\nissuer = \"{iss}\"\naudience = \"{AUDIENCE}\"\njwks_uri = \"{iss}/jwks\"\ndesktop_client_id = \"drive-desktop\"\n\n{targets}\n[limits]\nreservation_seconds = 2\npairing_seconds = 600\n",
        iss = idp.issuer,
    )
}

/// A port that no other test process gives out. Each test process locks a
/// block of ports below the range of outgoing connections and hands them
/// out in turn, so a port stays free between this call and its use, also
/// when several test binaries run at once.
pub fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static BLOCK: std::sync::OnceLock<(fs::File, u16)> = std::sync::OnceLock::new();
    static NEXT: AtomicU16 = AtomicU16::new(0);
    const SIZE: u16 = 100;
    let (_, first) = BLOCK.get_or_init(|| {
        let dir = std::env::temp_dir().join("drive-test-ports");
        fs::create_dir_all(&dir).unwrap();
        (0..120)
            .find_map(|i| {
                let file = fs::File::create(dir.join(i.to_string())).unwrap();
                file.try_lock().ok().map(|()| (file, 20_000 + i * SIZE))
            })
            .expect("a free block of test ports")
    });
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(n < SIZE, "this test process used all its ports");
        if StdListener::bind(("127.0.0.1", first + n)).is_ok() {
            return first + n;
        }
    }
}

/// The service as a child process, so that a test can kill it.
pub struct Service {
    pub child: Child,
    pub url: String,
    pub config: PathBuf,
    pub log: PathBuf,
}

impl Service {
    pub fn spawn(config: &Path, url: &str, log: &Path, faults: &str) -> Self {
        let out = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_drive-service"))
            .arg("--config")
            .arg(config)
            .env("DRIVE_FAULT_POINTS", faults)
            .env("DRIVE_TEST_ROUNDS", log.with_extension("rounds"))
            .env("RUST_LOG", "warn")
            .stdout(Stdio::null())
            .stderr(out)
            .spawn()
            .expect("the service binary");
        let mut s = Self {
            child,
            url: url.into(),
            config: config.into(),
            log: log.into(),
        };
        // A fault point can end the service before it was seen ready.
        if !faults.is_empty() {
            for _ in 0..20 {
                if s.child.try_wait().unwrap().is_some() {
                    return s;
                }
                if ureq::get(&format!("{}/healthz", s.url)).call().is_ok() {
                    return s;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if s.child.try_wait().unwrap().is_some() {
                return s;
            }
        }
        s.wait_ready();
        s
    }

    /// Waits for whole rounds of a background loop, such as "health".
    #[track_caller]
    pub fn rounds(&self, name: &str, rounds: usize) {
        whole_rounds(&self.log.with_extension("rounds"), name, rounds);
    }

    pub fn wait_ready(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if ureq::get(&format!("{}/healthz", self.url)).call().is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!(
            "the service did not start:\n{}",
            fs::read_to_string(&self.log).unwrap_or_default()
        );
    }

    /// Waits until the process ended by itself, at a fault point.
    pub fn expect_exit(&mut self) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code().unwrap_or(-1);
            }
            assert!(
                Instant::now() < deadline,
                "the service did not stop at the fault point"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Kills the service; `restart` starts it again.
    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    pub fn restart(&mut self, faults: &str) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        *self = Service::spawn(
            &self.config.clone(),
            &self.url.clone(),
            &self.log.clone(),
            faults,
        );
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One test: a database, an identity provider, a service and a target.
pub struct World {
    pub _rt: tokio::runtime::Runtime,
    pub idp: Idp,
    /// The URL of this world's database.
    pub db: String,
    pub dir: tempfile::TempDir,
    pub target: PathBuf,
    pub service: Service,
}

/// The database goes with its test.
impl Drop for World {
    fn drop(&mut self) {
        let _ = self.service.child.kill();
        let _ = self.service.child.wait();
        if std::env::var("DRIVE_TEST_KEEP").is_ok_and(|v| v == "1") {
            return;
        }
        let (Some(admin), name) = (admin_url(), self.db_name().to_string()) else {
            return;
        };
        self._rt.block_on(async {
            let Ok(pool) = sqlx::PgPool::connect(&admin).await else {
                return;
            };
            for name in [&name, &format!("{name}_backup")] {
                let drop = format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)");
                let _ = sqlx::query(sqlx::AssertSqlSafe(drop)).execute(&pool).await;
            }
        });
    }
}

impl World {
    pub fn new() -> Option<Self> {
        Self::with_targets("")
    }

    /// A world whose service has more targets, as TOML `[[targets]]`
    /// tables after the primary.
    pub fn with_targets(extra: &str) -> Option<Self> {
        Self::build(extra, None, "")
    }

    /// More targets after the primary, and more `[limits]` lines.
    pub fn configured(extra: &str, limits: &str) -> Option<Self> {
        Self::build(extra, None, limits)
    }

    /// The same, with everything that clients and the service say kept.
    /// Every client reaches the service through what keeps it.
    pub fn watched(limits: &str) -> Option<(Self, schema::Seen)> {
        admin_url()?;
        let port = free_port();
        let (url, seen) = schema::watch(format!("http://127.0.0.1:{port}"));
        Some((Self::build_at("", None, limits, port, url)?, seen))
    }

    /// A world with exactly these targets; `primary` is the directory that
    /// holds the primary root, for tests that look at its files.
    pub fn custom(targets: &str, primary: PathBuf) -> Option<Self> {
        Self::build(targets, Some(primary), "")
    }

    fn build(extra: &str, primary: Option<PathBuf>, limits: &str) -> Option<Self> {
        let port = free_port();
        let url = format!("http://127.0.0.1:{port}");
        Self::build_at(extra, primary, limits, port, url)
    }

    fn build_at(
        extra: &str,
        primary: Option<PathBuf>,
        limits: &str,
        port: u16,
        url: String,
    ) -> Option<Self> {
        let admin = admin_url()?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let db = fresh_database(&rt, &admin);
        let idp = Idp::start(&rt);
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let config = dir.path().join("service.toml");
        let (text, target) = match primary {
            Some(p) => (
                config_with_targets(&format!("127.0.0.1:{port}"), &db, &idp, extra),
                p,
            ),
            None => {
                let mut text = config_text(&format!("127.0.0.1:{port}"), &db, &idp, &target);
                if !extra.is_empty() {
                    let at = text.find("\n[limits]").unwrap();
                    text.insert_str(at, &format!("\n{extra}"));
                }
                (text, target)
            }
        };
        // A test may set a limit that the harness sets too.
        let text: String = text
            .lines()
            .filter(|l| {
                let name = l.split(" = ").next().unwrap_or("");
                !name.ends_with("_seconds") || !limits.contains(&format!("{name} = "))
            })
            .map(|l| format!("{l}\n"))
            .collect();
        let text = format!("{text}{}", limits.replace("{url}", &url));
        fs::write(&config, text).unwrap();
        let service = Service::spawn(&config, &url, &dir.path().join("service.log"), "");
        Some(Self {
            _rt: rt,
            idp,
            db: db.clone(),
            dir,
            target,
            service,
        })
    }

    /// Statements in the database that every test server has.
    pub fn admin(&self, sql: &[String]) {
        self.run_sql(&admin_url().unwrap(), sql);
    }

    /// One statement in the database of the service.
    pub fn sql(&self, sql: &str) {
        self.run_sql(&self.db, &[sql.to_string()]);
    }

    fn run_sql(&self, url: &str, sql: &[String]) {
        self._rt.block_on(async {
            let pool = sqlx::PgPool::connect(url).await.expect("test database");
            for q in sql {
                sqlx::query(sqlx::AssertSqlSafe(q.clone()))
                    .execute(&pool)
                    .await
                    .expect("admin statement");
            }
        });
    }

    fn db_name(&self) -> &str {
        self.db.rsplit_once('/').unwrap().1
    }

    /// Keeps the database as it is now. The service must be stopped.
    pub fn back_up_database(&self) {
        let n = self.db_name();
        self.admin(&[format!("CREATE DATABASE {n}_backup TEMPLATE {n}")]);
    }

    /// Puts the kept database in the place of the current one, which is
    /// lost. The service must be stopped.
    pub fn restore_database(&self) {
        let n = self.db_name();
        self.admin(&[
            format!("DROP DATABASE {n} WITH (FORCE)"),
            format!("ALTER DATABASE {n}_backup RENAME TO {n}"),
        ]);
    }

    /// Kills the service and drops its database: every piece of service
    /// state is gone.
    pub fn destroy_service_state(&mut self) {
        self.service.stop();
        let admin = admin_url().unwrap();
        let name = self.db.rsplit_once('/').unwrap().1.to_string();
        self._rt.block_on(async {
            let pool = sqlx::PgPool::connect(&admin).await.expect("test database");
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP DATABASE {name} WITH (FORCE)"
            )))
            .execute(&pool)
            .await
            .expect("drop database");
        });
    }

    pub fn store(&self, subject: &str) -> RemoteStore {
        let mut s = RemoteStore::new(&self.service.url, &self.idp.token(subject));
        s.backoff = Backoff {
            base: Duration::from_millis(50),
            cap: Duration::from_millis(500),
            attempts: 3,
        };
        s
    }
}

pub fn clock() -> u64 {
    drive_service::now()
}

/// Creates a vault through the service and opens a session of its device.
pub fn new_vault(w: &World) -> (Session, drive_archive::kit::Kit, Id) {
    let created = create_vault(&w.store("owner"), "test device", clock).expect("vault creation");
    let state = created.state;
    let vault = state.vault();
    let seed: [u8; 32] = hex::decode(&*state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    let store = VaultStore {
        remote: w.store("owner").with_device(state.device(), &seed),
        vault,
    };
    let mut session = Session::open(Arc::new(store), state, clock).expect("open session");
    session.segment_bytes = 1024 * 1024;
    session.window_bytes = 64 * 1024;
    (session, created.kit, vault)
}

/// A store of the vault's device, for raw requests.
pub fn device_store(w: &World, session: &Session) -> RemoteStore {
    let seed: [u8; 32] = hex::decode(&*session.state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    w.store("owner").with_device(session.state.device(), &seed)
}

pub fn add_file(session: &mut Session, name: &str, data: &[u8]) {
    let staged = session
        .stage_bytes(data, 1_700_000_000_000_000_000, name)
        .expect("stage");
    let id = Id::random();
    let mut op = Operation::new(OpKind::CreateFile, id);
    op.parent_id = Some(session.state.root());
    op.name = Some(name.as_bytes().to_vec());
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    session.commit(vec![op], &[staged]).expect("commit");
}

pub fn sample(len: usize, marker: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut x: u32 = 7;
    while out.len() < len {
        out.extend_from_slice(marker.as_bytes());
        for _ in 0..61 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            out.push((x >> 16) as u8);
        }
    }
    out.truncate(len);
    out
}

pub fn reader() -> PathBuf {
    workspace_bin("drive-recover", "drive-recover")
}

/// Restores the vault from the recovery root alone, with the kit, and
/// returns the restored bytes of `name`.
pub fn restore_from_root(w: &World, kit: &drive_archive::kit::Kit, name: &str) -> Vec<u8> {
    let kit_path = w
        .dir
        .path()
        .join(format!("vault-{}.kit", Id::random().hex()));
    fs::write(&kit_path, kit.render(None, None)).unwrap();
    let out = w.dir.path().join(format!("restore-{}", Id::random().hex()));
    let result = Command::new(reader())
        .arg("restore")
        .arg("--key-file")
        .arg(&kit_path)
        .arg("--source")
        .arg(&w.target)
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "the reader failed: {}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    fs::read(out.join(name)).expect("restored file")
}

pub fn every_stored_byte(root: &Path) -> Vec<u8> {
    let mut all = Vec::new();
    pub fn walk(dir: &Path, all: &mut Vec<u8>) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, all);
            } else {
                all.extend(fs::read(&p).unwrap());
            }
        }
    }
    walk(root, &mut all);
    all
}

pub fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

pub fn problem_code<T: std::fmt::Debug>(r: Result<T, Failure>) -> String {
    match r {
        Err(Failure::Problem(p)) => p.code,
        other => panic!("expected a problem, got {other:?}"),
    }
}

/// A binary of the workspace, built when missing.
pub fn workspace_bin(package: &str, bin: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_BIN_EXE_drive-service"))
        .parent()
        .unwrap()
        .to_path_buf();
    let path = dir.join(bin);
    // scripts/test-parallel.sh built every binary before it started.
    if std::env::var_os("DRIVE_TEST_BINS_BUILT").is_some() {
        assert!(path.exists(), "{} is not built", path.display());
        return path;
    }
    let status = Command::new(env!("CARGO"))
        .args(["build", "-q", "-p", package, "--bin", bin])
        .status()
        .unwrap();
    assert!(status.success(), "cannot build {bin}");
    path
}

/// The daemon of one test device as a child process.
pub struct DaemonProc {
    pub child: Child,
    pub home: PathBuf,
    pub bin: PathBuf,
}

impl DaemonProc {
    pub fn spawn(bin: &Path, home: &Path, faults: &str) -> Self {
        Self::spawn_with(bin, home, faults, &[], &[])
    }

    /// A daemon with more arguments after `daemon` and more environment.
    pub fn spawn_with(
        bin: &Path,
        home: &Path,
        faults: &str,
        args: &[&str],
        envs: &[(&str, &str)],
    ) -> Self {
        fs::create_dir_all(home).unwrap();
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(home.join("daemon.log"))
            .unwrap();
        let child = Command::new(bin)
            .arg("daemon")
            .args(args)
            .env("DRIVE_HOME", home)
            .env("DRIVE_SEGMENT_BYTES", "1048576")
            .env("DRIVE_TEST_KDF_LOG_N", "10")
            .env("DRIVE_BACKOFF_MS", "50")
            .env("DRIVE_DAEMON_FAULT", faults)
            .env("DRIVE_TEST_ROUNDS", home.join("rounds"))
            // Never the session of the person who runs the tests.
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .envs(envs.iter().copied())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let d = Self {
            child,
            home: home.into(),
            bin: bin.into(),
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while d.cli(&["status"]).0 != 0 {
            assert!(Instant::now() < deadline, "the daemon did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        d
    }

    /// Runs the CLI with JSON output; returns the exit code and the last
    /// JSON line.
    pub fn cli(&self, args: &[&str]) -> (i32, serde_json::Value) {
        self.cli_env(args, &[])
    }

    pub fn cli_env(&self, args: &[&str], envs: &[(&str, &Path)]) -> (i32, serde_json::Value) {
        let out = Command::new(&self.bin)
            .arg("--json")
            .args(args)
            .env("DRIVE_HOME", &self.home)
            .envs(envs.iter().map(|(k, v)| (*k, *v)))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let last = text.lines().last().unwrap_or("null");
        (
            out.status.code().unwrap_or(-1),
            serde_json::from_str(last).unwrap_or(serde_json::Value::Null),
        )
    }

    /// Waits for whole rounds of work in the background: a "turn" of the
    /// scheduler, a "job", a "cleanup" or a look at the "keyring".
    #[track_caller]
    pub fn rounds(&self, name: &str, rounds: usize) {
        whole_rounds(&self.home.join("rounds"), name, rounds);
    }

    /// How often this work was done since the daemon has its home.
    pub fn noted(&self, name: &str) -> usize {
        noted(&self.home.join("rounds"), name)
    }

    pub fn expect_exit(&mut self) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                return s.code().unwrap_or(-1);
            }
            assert!(
                Instant::now() < deadline,
                "the daemon did not stop at its fault point"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn restart(&mut self, faults: &str) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        *self = DaemonProc::spawn(&self.bin.clone(), &self.home.clone(), faults);
    }
}

impl Drop for DaemonProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A daemon whose computer holds a new vault, and what its tests ask often.
pub struct Desk {
    pub d: DaemonProc,
    pub dir: PathBuf,
    pub pass: PathBuf,
}

impl Desk {
    pub fn new(w: &World) -> Self {
        Self::with(w, &[])
    }

    pub fn with(w: &World, envs: &[(&str, &str)]) -> Self {
        let bin = workspace_bin("drive-daemon", "drive");
        let dir = w.dir.path().to_path_buf();
        let pass = dir.join("pass");
        fs::write(dir.join("token"), w.idp.token("owner")).unwrap();
        fs::write(&pass, "a passphrase\n").unwrap();
        let d = DaemonProc::spawn_with(&bin, &dir.join("device"), "", &[], envs);
        let desk = Self { d, dir, pass };
        desk.ok(&[
            "create-vault",
            "--service",
            &w.service.url,
            "--token-file",
            &desk.at("token"),
            "--passphrase-file",
            &desk.at("pass"),
            "--kit-out",
            &desk.at("kit"),
        ]);
        desk
    }

    pub fn at(&self, name: &str) -> String {
        self.dir.join(name).display().to_string()
    }

    /// A command that must work.
    pub fn ok(&self, args: &[&str]) -> serde_json::Value {
        let (code, r) = self.d.cli(args);
        assert_eq!(code, 0, "{args:?}: {r}");
        r
    }

    /// The reason of a command that must not work.
    pub fn refused(&self, args: &[&str]) -> String {
        let (code, r) = self.d.cli(args);
        assert_ne!(code, 0, "{args:?}: {r}");
        r["error"].as_str().unwrap_or_default().to_string()
    }

    /// Any operation of the local interface.
    pub fn call(&self, request: serde_json::Value) -> Result<serde_json::Value, String> {
        let paths = drive_daemon::paths::Paths {
            state: self.d.home.join("state"),
            runtime: self.d.home.join("run"),
        };
        drive_daemon::ipc::call(&paths, request)
    }

    /// Writes a file with these bytes and returns its path.
    pub fn file(&self, name: &str, data: &[u8]) -> String {
        fs::write(self.dir.join(name), data).unwrap();
        self.at(name)
    }

    pub fn folder(&self, name: &str) -> String {
        fs::create_dir_all(self.dir.join(name)).unwrap();
        self.at(name)
    }

    pub fn entries(&self, folder: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.dir.join(folder))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    pub fn job(&self, id: i64) -> serde_json::Value {
        self.call(serde_json::json!({"op": "job", "job": id}))
            .unwrap()
    }

    /// Waits until a job is in this state.
    pub fn wait(&self, id: i64, state: &str) -> serde_json::Value {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let j = self.job(id);
            if j["state"] == state {
                return j;
            }
            assert!(Instant::now() < end, "never {state}: {j}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn unlock(&self) {
        self.ok(&["unlock", "--passphrase-file", &self.at("pass")]);
    }

    /// The vault as the core of this device opens it, past the rules that
    /// the daemon keeps.
    pub fn session(&self, w: &World) -> Session {
        use drive_daemon::keystore::{Opener, Unlocked};
        let file = self.d.home.join("state/keystore.sealed");
        let state = Unlocked::open(&file, Opener::Passphrase("a passphrase".to_string().into()))
            .unwrap()
            .contents
            .device;
        let seed: [u8; 32] = hex::decode(&*state.device_seed)
            .unwrap()
            .try_into()
            .unwrap();
        let store = VaultStore {
            remote: w.store("owner").with_device(state.device(), &seed),
            vault: state.vault(),
        };
        let mut s = Session::open(Arc::new(store), state, clock).unwrap();
        s.segment_bytes = 1024 * 1024;
        s
    }
}

/// The second reader, or none when Go is missing.
pub fn go_reader(w: &World) -> Option<PathBuf> {
    let go = w.dir.path().join("drive-recover-go");
    if !go.exists() {
        let readers = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../readers/go");
        let Ok(built) = Command::new("go")
            .args(["build", "-o"])
            .arg(&go)
            .arg("./cmd/drive-recover-go")
            .current_dir(readers)
            .status()
        else {
            skip("the Go reader, since Go is missing");
            return None;
        };
        assert!(built.success());
    }
    Some(go)
}

/// The same with the second reader, or none when Go is missing.
pub fn restore_all_with_go(w: &World, kit_path: &Path) -> Option<PathBuf> {
    let go = go_reader(w)?;
    let out = w.dir.path().join(format!("go-{}", Id::random().hex()));
    let r = Command::new(&go)
        .arg("restore")
        .arg("--key-file")
        .arg(kit_path)
        .arg("--source")
        .arg(&w.target)
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    Some(out)
}

/// The names and bytes of every file below a restored folder.
pub fn restored(out: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut all = std::collections::BTreeMap::new();
    let mut open = vec![out.to_path_buf()];
    while let Some(dir) = open.pop() {
        for e in fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            let name = p.strip_prefix(out).unwrap().display().to_string();
            if name == ".drive-restore" || name.ends_with("restore-name-map.json") {
                continue;
            }
            if p.is_dir() {
                open.push(p);
            } else {
                all.insert(name, fs::read(&p).unwrap());
            }
        }
    }
    all
}

/// Restores everything from the recovery root and returns the folder.
pub fn restore_all(w: &World, kit_path: &Path) -> PathBuf {
    let out = w.dir.path().join(format!("restore-{}", Id::random().hex()));
    let result = Command::new(reader())
        .arg("restore")
        .arg("--key-file")
        .arg(kit_path)
        .arg("--source")
        .arg(&w.target)
        .arg("--output")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "the reader failed: {}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    out
}

/// A signature-checking S3 server (s3s-fs) for tests, when DRIVE_TEST_S3FS
/// names its binary. Each bucket is a directory below `root`.
pub struct S3Server {
    child: Child,
    pub endpoint: String,
    pub root: PathBuf,
    pub credentials: PathBuf,
}

pub const S3_ACCESS: &str = "AKDRIVETEST";
pub const S3_SECRET: &str = "drive/test+secret";

impl S3Server {
    pub fn start(dir: &Path) -> Option<Self> {
        let bin = std::env::var("DRIVE_TEST_S3FS").ok()?;
        let root = dir.join("s3");
        fs::create_dir_all(&root).unwrap();
        let credentials = dir.join("aws-credentials");
        fs::write(
            &credentials,
            format!(
                "[drill]\naws_access_key_id = {S3_ACCESS}\naws_secret_access_key = {S3_SECRET}\n"
            ),
        )
        .unwrap();
        let port = free_port();
        let child = Command::new(bin)
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .args(["--access-key", S3_ACCESS, "--secret-key", S3_SECRET])
            .arg(&root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start s3s-fs");
        for _ in 0..200 {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Some(Self {
            child,
            endpoint: format!("http://127.0.0.1:{port}"),
            root,
            credentials,
        })
    }

    /// Creates a bucket and returns its directory.
    pub fn bucket(&self, name: &str) -> PathBuf {
        let dir = self.root.join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A `[[targets]]` table for the service.
    pub fn target(&self, id: &str, bucket: &str, prefix: &str, replica: bool) -> String {
        self.bucket(bucket);
        format!(
            "[[targets]]\nkind = \"s3\"\nid = \"{id}\"\nendpoint = \"{}\"\nregion = \"us-east-1\"\nbucket = \"{bucket}\"\nprefix = \"{prefix}\"\naccess_key = \"{S3_ACCESS}\"\nsecret_key = \"{S3_SECRET}\"\nreplica = {replica}\n",
            self.endpoint
        )
    }

    /// The reader's arguments and environment for an S3 source.
    pub fn reader(&self, cmd: &mut Command) {
        cmd.arg("--endpoint")
            .arg(&self.endpoint)
            .arg("--profile")
            .arg("drill")
            .env("AWS_SHARED_CREDENTIALS_FILE", &self.credentials)
            .env("AWS_CONFIG_FILE", "/nonexistent");
    }
}

impl Drop for S3Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The address of a proxy before the server at `to`, and how many requests
/// went through it.
pub fn counting_proxy(to: &str) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    counting(to, &[" HTTP/1.1\r\n"])
}

/// The same for the requests that hold one of `marks` in their first line.
pub fn counting(
    to: &str,
    marks: &'static [&'static str],
) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpStream};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let to = to.strip_prefix("http://").unwrap().to_string();
    let listener = StdListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            // The server can be stopped by the test.
            let Ok(mut server) = TcpStream::connect(&to) else {
                continue;
            };
            let (mut from, mut back) = (server.try_clone().unwrap(), client.try_clone().unwrap());
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut from, &mut back);
                let _ = back.shutdown(Shutdown::Both);
            });
            let counted = counted.clone();
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 1 << 20];
                while let Ok(n @ 1..) = client.read(&mut buf) {
                    let starts = marks.iter().flat_map(|m| {
                        let all = buf[..n].windows(m.len());
                        all.filter(|w| *w == m.as_bytes())
                    });
                    counted.fetch_add(starts.count(), Ordering::SeqCst);
                    if server.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
                let _ = server.shutdown(Shutdown::Both);
            });
        }
    });
    (url, count)
}

/// Runs a command of the service beside or instead of the running one.
pub fn service_command(w: &World, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_drive-service"))
        .arg("--config")
        .arg(&w.service.config)
        .args(args)
        .output()
        .unwrap();
    let said = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8_lossy(&said).into())
}

/// Changes the configuration of a stopped service.
pub fn change_config(w: &World, from: &str, to: &str) {
    let text = fs::read_to_string(&w.service.config).unwrap();
    assert!(text.contains(from), "{from} is not in {text}");
    fs::write(&w.service.config, text.replacen(from, to, 1)).unwrap();
}

/// A session of a device from what it kept.
pub fn reopen(
    w: &World,
    state: &drive_client::state::DeviceState,
    subject: &str,
) -> drive_client::Result<Session> {
    Session::open(
        Arc::new(vault_store(w, state, subject)),
        state.clone(),
        clock,
    )
}

pub fn vault_store(
    w: &World,
    state: &drive_client::state::DeviceState,
    subject: &str,
) -> VaultStore {
    let seed: [u8; 32] = hex::decode(&*state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    VaultStore {
        remote: w.store(subject).with_device(state.device(), &seed),
        vault: state.vault(),
    }
}

/// Makes COMMIT of each new revision take two seconds.
pub fn slow_commits(w: &World) {
    w.sql("CREATE FUNCTION slow() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_sleep(2); RETURN NULL; END $$");
    w.sql("CREATE CONSTRAINT TRIGGER slow AFTER INSERT ON revisions DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION slow()");
}

/// The address of a proxy before the service that takes one request to
/// `path` to the service and closes its connection a second later, as a
/// client that goes away does. Every other request passes.
pub fn leaving_client(w: &World, path: &'static str) -> String {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    let to = w.service.url.strip_prefix("http://").unwrap().to_string();
    let listener = StdListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let left = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let (mut client, mut server) = (client.unwrap(), TcpStream::connect(&to).unwrap());
            let (mut from, mut back) = (server.try_clone().unwrap(), client.try_clone().unwrap());
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut from, &mut back);
                let _ = back.shutdown(Shutdown::Both);
            });
            let left = left.clone();
            std::thread::spawn(move || {
                let mut buf = vec![0u8; 1 << 20];
                let mut leaves = None;
                loop {
                    match client.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if server.write_all(&buf[..n]).is_err() {
                                break;
                            }
                            if contains(&buf[..n], path.as_bytes())
                                && !left.swap(true, Ordering::SeqCst)
                            {
                                // The body may come in a later part.
                                let wait = Some(Duration::from_millis(50));
                                client.set_read_timeout(wait).unwrap();
                                leaves = Some(Instant::now() + Duration::from_secs(1));
                            }
                        }
                        Err(_) if leaves.is_some() => {}
                        Err(_) => break,
                    }
                    if leaves.is_some_and(|at| Instant::now() >= at) {
                        let _ = client.shutdown(Shutdown::Both);
                        break;
                    }
                }
                let _ = server.shutdown(Shutdown::Both);
            });
        }
    });
    url
}

/// Another session of the same device, through the service at `url`.
pub fn session_at(w: &World, session: &Session, url: &str) -> Session {
    let seed: [u8; 32] = hex::decode(&*session.state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    let mut remote =
        RemoteStore::new(url, &w.idp.token("owner")).with_device(session.state.device(), &seed);
    remote.backoff.attempts = 1;
    let store = VaultStore {
        remote,
        vault: session.state.vault(),
    };
    Session::open(Arc::new(store), session.state.clone(), clock).expect("open session")
}

/// The one value that a query of the service's database gives, as text.
pub fn query(w: &World, sql: &str) -> String {
    w._rt.block_on(async {
        let pool = sqlx::PgPool::connect(&w.db).await.expect("test database");
        let v: Option<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT ({sql})::text")))
                .fetch_one(&pool)
                .await
                .expect("a query");
        v.unwrap_or_default()
    })
}

/// A device of the same person joins the vault of `owner`.
pub fn join(w: &World, owner: &mut Session, capabilities: u64) -> Session {
    use drive_archive::model::Bootstrap;
    use drive_client::pairing::{complete_pairing, fingerprint, PairingKeys};
    use drive_protocol as wire;
    let keys = PairingKeys::generate();
    let remote = || {
        w.store("owner")
            .with_device(keys.device_id, &keys.signing.seed())
    };
    let created = remote()
        .create_pairing(&wire::CreatePairing {
            vault_id: None,
            device_id: keys.device_id.hex(),
            signing_key: hex::encode(keys.signing.public()),
            unwrap_recipient: keys.unwrap_recipient(),
            platform: "linux".into(),
            capabilities,
            code_version: drive_client::pairing::CODE_VERSION,
        })
        .unwrap();
    let (bootstrap, _) = Bootstrap::open(&created.bootstrap).unwrap();
    let request = Id::parse_hex(&created.request_id).unwrap();
    let code = fingerprint(
        &bootstrap.trust_anchor,
        request,
        keys.device_id,
        &keys.signing.public(),
        &keys.unwrap_recipient(),
    );
    let of_owner = device_store(w, owner);
    drive_remote::approve_pairing(
        owner,
        &of_owner,
        request,
        &code,
        "worker",
        Some(capabilities),
    )
    .unwrap();
    let info = remote().get_pairing(request).unwrap();
    let vault = owner.state.vault();
    let store = || {
        Arc::new(VaultStore {
            remote: remote(),
            vault,
        })
    };
    let state = complete_pairing(
        store(),
        &keys,
        bootstrap.trust_anchor,
        vault,
        Id::parse_hex(info.grant_id.as_deref().unwrap()).unwrap(),
        &wire::b64::decode(info.envelope.as_deref().unwrap()).unwrap(),
        "worker",
        clock,
    )
    .unwrap();
    Session::open(store(), state, clock).unwrap()
}

/// A request with the account session of `subject` and no device: the status
/// and the answer.
pub fn ask(
    w: &World,
    subject: &str,
    method: &str,
    path: &str,
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    let request = ureq::request(
        method,
        &format!("{}{}{path}", w.service.url, drive_protocol::PREFIX),
    )
    .set("authorization", &format!("Bearer {}", w.idp.token(subject)));
    let answer = if method == "GET" || method == "DELETE" {
        request.call()
    } else {
        request
            .set("content-type", "application/json")
            .send_string(&body.to_string())
    };
    let answer = match answer {
        Ok(r) | Err(ureq::Error::Status(_, r)) => r,
        Err(e) => panic!("{method} {path}: {e}"),
    };
    let status = answer.status();
    let text = answer.into_string().unwrap();
    (status, serde_json::from_str(&text).unwrap_or_default())
}

/// The configuration of a deployment for several accounts. `boss` has the role
/// of an administrator.
pub const HOSTED: &str = "[accounts]\nadministrators = [\"boss\"]\nprivate_storage = true\n\
     storage_key = \"0123456789abcdef0123456789abcdef\"\n";

/// An invitation of an account by `boss`: its secret.
pub fn invite_account(w: &World, quota: Option<u64>) -> String {
    let secret: [u8; 32] = *Id::random()
        .0
        .iter()
        .chain(&Id::random().0)
        .copied()
        .collect::<Vec<u8>>()
        .first_chunk()
        .unwrap();
    let digest = drive_archive::Digest::of(&secret).hex();
    let body = serde_json::json!({ "secretDigest": digest, "quotaBytes": quota });
    let (status, said) = ask(w, "boss", "POST", "/admin/invitations", body);
    assert_eq!(status, 201, "{said}");
    hex::encode(secret)
}

/// Gives `subject` an account with storage of its own.
pub fn account(w: &World, subject: &str, quota: Option<u64>) {
    let secret = invite_account(w, quota);
    let body = serde_json::json!({ "secret": secret });
    let (status, said) = ask(w, subject, "POST", "/account/accept", body);
    assert_eq!(
        (status, said["state"].as_str()),
        (200, Some("active")),
        "{said}"
    );
}

/// A new vault of `subject`.
pub fn vault_of(w: &World, subject: &str) -> (Session, drive_archive::kit::Kit, Id) {
    let made = create_vault(&w.store(subject), "test device", clock).expect("vault creation");
    let vault = made.state.vault();
    let seed: [u8; 32] = hex::decode(&*made.state.device_seed)
        .unwrap()
        .try_into()
        .unwrap();
    let remote = w.store(subject).with_device(made.state.device(), &seed);
    let store = Arc::new(drive_remote::VaultStore { remote, vault });
    let mut s = Session::open(store, made.state, clock).unwrap();
    s.segment_bytes = 1024 * 1024;
    (s, made.kit, vault)
}

/// The program that converts videos beside a service. It ends with this.
pub struct Converter(Child);

impl Drop for Converter {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Converter {
    /// Each video that it holds has a folder in `scratch`.
    pub fn start(service: &str, port: u16, scratch: &Path, idle_ms: &str) -> Self {
        let child = Command::new(workspace_bin("drive-daemon", "drive"))
            .args(["convert", "--service", service, "--listen"])
            .arg(format!("127.0.0.1:{port}"))
            .env("TMPDIR", scratch)
            .env("DRIVE_TEST_CONVERT_IDLE_MS", idle_ms)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let this = Self(child);
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "the converter never listened");
            lasts(Duration::from_millis(50));
        }
        this
    }
}

/// The program that downloads from the web beside a service. It ends with
/// this.
pub struct Fetcher(Child);

impl Drop for Fetcher {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Fetcher {
    /// `local` lets it reach the website of a test, which is on this computer.
    pub fn start(service: &str, port: u16, local: bool) -> Self {
        let mut c = Command::new(workspace_bin("drive-fetch", "drive-fetch"));
        c.args(["--service", service, "--listen"])
            .arg(format!("127.0.0.1:{port}"))
            .env("DRIVE_TEST_FETCH_NEWS_MS", "200")
            .env_remove("DRIVE_TEST_FETCH_LOCAL")
            .stdout(Stdio::null());
        if local {
            c.env("DRIVE_TEST_FETCH_LOCAL", "1");
        }
        let this = Self(c.spawn().unwrap());
        let end = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < end, "the fetcher never listened");
            lasts(Duration::from_millis(50));
        }
        this
    }

    /// The lines of `service.toml` for one at this port.
    pub fn table(port: u16) -> String {
        format!("\n[fetcher]\nurl = \"http://127.0.0.1:{port}\"\nsilent_seconds = 3\n")
    }
}
