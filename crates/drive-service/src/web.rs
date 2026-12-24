//! The browser client: static assets under a strict content security
//! policy, and its sign-in. The service signs in at the identity provider
//! with the authorization code flow and PKCE and keeps the session behind
//! a cookie that no script can read. The page loads no script from
//! elsewhere and talks only to this service.

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::auth::{cookie, csrf_of, same, Account, SESSION_COOKIE};
use crate::config::{Config, Web};
use crate::problem::{Problem, Result};
use crate::SharedState;

/// The policy of every page of the client. Each shared folder runs in a frame
/// with keys and a worker of its own, so this origin may frame itself, and
/// nobody else may.
const POLICY: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; \
    style-src 'self'; font-src 'self'; img-src 'self' blob:; media-src 'self' blob:; \
    connect-src 'self'; worker-src 'self'; manifest-src 'self'; base-uri 'none'; \
    form-action 'none'; frame-src 'self'; frame-ancestors 'self'";

/// Adds the pages of the browser client below every other route.
pub fn with_client(router: Router, config: &Config) -> std::result::Result<Router, String> {
    let Some(Web { root, .. }) = &config.web else {
        return Ok(router);
    };
    let index = root.join("index.html");
    if !index.is_file() {
        return Err(format!("web.root: {} does not exist", index.display()));
    }
    let policy = HeaderValue::from_static(POLICY);
    // The build writes a compressed copy beside each file that gains by it.
    // A download that this server lacks is an error, never the page: a person
    // would keep the page under the name of the recovery reader.
    let downloads = ServeDir::new(root.join("download"));
    let files = ServeDir::new(root)
        .precompressed_br()
        .precompressed_gzip()
        .fallback(ServeFile::new(index));
    let set =
        |name: HeaderName, value: HeaderValue| SetResponseHeaderLayer::overriding(name, value);
    let pages = Router::new()
        .nest_service("/download", downloads)
        .fallback_service(files)
        .layer(set(header::CONTENT_SECURITY_POLICY, policy))
        .layer(set(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(set(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
        .layer(axum::middleware::from_fn(cached))
        // An isolated page: no other window shares its memory.
        .layer(set(
            HeaderName::from_static("cross-origin-opener-policy"),
            HeaderValue::from_static("same-origin"),
        ))
        .layer(set(
            HeaderName::from_static("cross-origin-embedder-policy"),
            HeaderValue::from_static("require-corp"),
        ));
    Ok(router.merge(pages))
}

/// The names of built assets hold their digest, so a browser keeps them for
/// good. The page itself is always asked for again.
async fn cached(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let asset = request.uri().path().starts_with("/assets/");
    let mut answer = next.run(request).await;
    // An unknown name gives the page.
    let page = answer
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|t| t.as_bytes().starts_with(b"text/html"));
    let value = if asset && !page && answer.status().is_success() {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    answer
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(value));
    answer
}

/// What a client needs before it signs in. It holds no secret.
pub async fn client_config(State(state): State<SharedState>) -> Json<drive_protocol::ClientConfig> {
    Json(drive_protocol::ClientConfig {
        versions: drive_protocol::PROTOCOL_VERSIONS.to_vec(),
        issuer: state.oidc.issuer().into(),
        audience: state.oidc.audience().into(),
        desktop_client_id: state.oidc.desktop_client().map(str::to_string),
        web_sign_in: state.web.is_some(),
    })
}

pub fn routes() -> Router<SharedState> {
    Router::new().route("/client-config", get(client_config))
}

/// The cookie that ties a sign-in to the browser that started it. It is
/// Lax, because it returns with the redirect of the identity provider.
const FLOW_COOKIE: &str = "drive_sign_in";

pub fn sign_in_routes() -> Router<SharedState> {
    Router::new()
        .route("/auth/sign-in", get(sign_in))
        .route("/auth/callback", get(callback))
        .route("/auth/session", get(session))
        .route("/auth/sign-out", post(sign_out))
        .route("/auth/{*rest}", any(|| async { Problem::not_found() }))
}

/// The sign-ins that may wait for their return at once.
const WAITING_SIGN_INS: i64 = 1000;

fn secret() -> String {
    use base64::Engine;
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).expect("the system random source");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

fn set_cookie(web: &Web, name: &str, value: &str, same_site: &str, age: u64) -> HeaderValue {
    // A deployment is behind TLS; only a loopback test is not.
    let secure = if web.public_url.starts_with("https://") {
        "; Secure"
    } else {
        ""
    };
    HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; HttpOnly; SameSite={same_site}; Max-Age={age}{secure}"
    ))
    .expect("a cookie of plain text")
}

fn web_of(state: &SharedState) -> Result<&Web> {
    state.web.as_ref().ok_or_else(Problem::not_found)
}

fn redirect_uri(web: &Web) -> String {
    format!("{}/auth/callback", web.public_url.trim_end_matches('/'))
}

async fn sign_in(State(state): State<SharedState>) -> Result<Response> {
    use base64::Engine;
    use sha2::Digest;
    let web = web_of(&state)?;
    let d = state
        .oidc
        .discovery()
        .await
        .map_err(|e| Problem::unavailable("identityProviderUnavailable", e, 5))?;
    let waiting: i64 = sqlx::query_scalar("SELECT count(*) FROM sign_ins WHERE expires_at > now()")
        .fetch_one(&state.db)
        .await?;
    if waiting >= WAITING_SIGN_INS {
        return Err(Problem::new(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "tooManySignIns",
            "too many sign-ins wait at the identity provider; try again in a few minutes",
        )
        .retry(60));
    }
    let (flow, verifier, nonce) = (secret(), secret(), secret());
    sqlx::query("DELETE FROM sign_ins WHERE expires_at < now()")
        .execute(&state.db)
        .await?;
    sqlx::query(
        "INSERT INTO sign_ins (state_digest, verifier, nonce, expires_at) \
         VALUES ($1, $2, $3, now() + interval '10 minutes')",
    )
    .bind(blake3::hash(flow.as_bytes()).as_bytes().as_slice())
    .bind(&verifier)
    .bind(&nonce)
    .execute(&state.db)
    .await?;
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let mut to = reqwest::Url::parse(&d.authorization_endpoint)
        .map_err(|e| Problem::internal(format!("the authorization endpoint: {e}")))?;
    to.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &web.client_id)
        .append_pair("redirect_uri", &redirect_uri(web))
        .append_pair("scope", &web.scope)
        .append_pair("state", &flow)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    let mut r = Redirect::to(to.as_str()).into_response();
    r.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(web, FLOW_COOKIE, &flow, "Lax", 600),
    );
    Ok(r)
}

#[derive(Deserialize)]
struct Returned {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// The way back from the identity provider. A failure goes to the page as
/// a word in the address; the page says what it means.
async fn callback(
    State(state): State<SharedState>,
    Query(q): Query<Returned>,
    headers: HeaderMap,
) -> Result<Response> {
    let web = web_of(&state)?;
    let page = |word: &str| Redirect::to(&format!("/?signin={word}")).into_response();
    let (Some(flow), Some(code)) = (q.state, q.code) else {
        tracing::info!("a sign-in was refused: {}", q.error.unwrap_or_default());
        return Ok(page("refused"));
    };
    // The browser that returns is the one that started.
    if !cookie(&headers, FLOW_COOKIE).is_some_and(|c| same(c.as_bytes(), flow.as_bytes())) {
        return Ok(page("mismatch"));
    }
    let started: Option<(String, String)> = sqlx::query_as(
        "DELETE FROM sign_ins WHERE state_digest = $1 AND expires_at > now() \
         RETURNING verifier, nonce",
    )
    .bind(blake3::hash(flow.as_bytes()).as_bytes().as_slice())
    .fetch_optional(&state.db)
    .await?;
    let Some((verifier, nonce)) = started else {
        return Ok(page("expired"));
    };
    let account = match exchange(&state, web, &code, &verifier, &nonce).await {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!("a sign-in failed: {e}");
            return Ok(page("failed"));
        }
    };
    let session = secret();
    sqlx::query("INSERT INTO web_sessions (digest, account, subject) VALUES ($1, $2, $3)")
        .bind(blake3::hash(session.as_bytes()).as_bytes().as_slice())
        .bind(&account.key)
        .bind(&account.subject)
        .execute(&state.db)
        .await?;
    let mut r = Redirect::to("/").into_response();
    let age = state.limits.web_absolute_seconds;
    r.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(web, SESSION_COOKIE, &session, "Strict", age),
    );
    r.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(web, FLOW_COOKIE, "", "Lax", 0),
    );
    Ok(r)
}

async fn exchange(
    state: &SharedState,
    web: &Web,
    code: &str,
    verifier: &str,
    nonce: &str,
) -> std::result::Result<Account, String> {
    #[derive(Deserialize)]
    struct Tokens {
        id_token: String,
    }
    let d = state.oidc.discovery().await?;
    let redirect = redirect_uri(web);
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", &redirect),
        ("client_id", &web.client_id),
        ("code_verifier", verifier),
    ];
    let secret = web.client_secret.as_ref().map(|s| s.value()).transpose()?;
    if let Some(s) = &secret {
        form.push(("client_secret", s));
    }
    let t: Tokens = state
        .oidc
        .http
        .post(&d.token_endpoint)
        .form(&form)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("the token endpoint: {e}"))?
        .json()
        .await
        .map_err(|e| format!("the token endpoint: {e}"))?;
    let (account, got) = state
        .oidc
        .verify(&t.id_token, &web.client_id)
        .await
        .map_err(|_| "the identity token does not verify".to_string())?;
    if got.as_deref() != Some(nonce) {
        return Err("the identity token answers another sign-in".into());
    }
    Ok(account)
}

/// Whether the browser is signed in, the CSRF proof of its session, and how
/// many vaults the account has, so that the first launch suggests the
/// choice that can work.
async fn session(State(state): State<SharedState>, headers: HeaderMap) -> Result<Response> {
    let Some(s) = cookie(&headers, SESSION_COOKIE) else {
        return Err(Problem::unauthorized("not signed in"));
    };
    let account = state.oidc.web_session(s).await?;
    let vaults: i64 =
        sqlx::query_scalar("SELECT count(*) FROM vaults WHERE account = $1 AND NOT shared")
            .bind(&account.key)
            .fetch_one(&state.db)
            .await?;
    let mut r = Json(json!({ "csrf": csrf_of(s), "vaults": vaults })).into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(r)
}

/// Ends the session on the service and in the browser.
async fn sign_out(State(state): State<SharedState>, headers: HeaderMap) -> Result<Response> {
    let web = web_of(&state)?;
    state.oidc.account(&headers).await?;
    if let Some(s) = cookie(&headers, SESSION_COOKIE) {
        sqlx::query("DELETE FROM web_sessions WHERE digest = $1")
            .bind(blake3::hash(s.as_bytes()).as_bytes().as_slice())
            .execute(&state.db)
            .await?;
    }
    let mut r = Json(json!({})).into_response();
    r.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(web, SESSION_COOKIE, "", "Strict", 0),
    );
    Ok(r)
}
