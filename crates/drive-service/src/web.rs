//! The delivery of the browser client: static assets under a strict content
//! security policy, and what a page needs to sign in. The unlocked client
//! loads no script from elsewhere and talks only to this service and the
//! identity provider.

use axum::extract::State;
use axum::http::{header, HeaderName, HeaderValue};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;

use crate::config::{Config, Web};
use crate::SharedState;

/// The origin of an address, for the policy.
fn origin(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    matches!(u.scheme(), "https" | "http").then(|| u.origin().ascii_serialization())
}

pub fn policy(issuer: &str) -> String {
    let idp = origin(issuer).map(|o| format!(" {o}")).unwrap_or_default();
    [
        "default-src 'none'".to_string(),
        "script-src 'self' 'wasm-unsafe-eval'".into(),
        "style-src 'self'".into(),
        "font-src 'self'".into(),
        "img-src 'self' blob:".into(),
        "media-src 'self' blob:".into(),
        format!("connect-src 'self'{idp}"),
        "worker-src 'self'".into(),
        "manifest-src 'self'".into(),
        "base-uri 'none'".into(),
        "form-action 'none'".into(),
        "frame-ancestors 'none'".into(),
    ]
    .join("; ")
}

/// Adds the pages of the browser client below every other route.
pub fn with_client(router: Router, config: &Config) -> Result<Router, String> {
    let Some(Web { root, .. }) = &config.web else {
        return Ok(router);
    };
    let index = root.join("index.html");
    if !index.is_file() {
        return Err(format!("web.root: {} does not exist", index.display()));
    }
    let policy = HeaderValue::from_str(&policy(&config.identity.issuer))
        .map_err(|_| "the issuer does not fit a header".to_string())?;
    let files = ServeDir::new(root).fallback(ServeFile::new(index));
    let set =
        |name: HeaderName, value: HeaderValue| SetResponseHeaderLayer::overriding(name, value);
    let pages = Router::new()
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
        // The names of built assets hold their digest, but the page must
        // always ask for the current one.
        .layer(set(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache"),
        ))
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

/// How a browser signs in. It holds no secret.
pub async fn client_config(State(state): State<SharedState>) -> Json<serde_json::Value> {
    Json(json!({
        "versions": drive_protocol::PROTOCOL_VERSIONS,
        "issuer": state.oidc.issuer(),
        "audience": state.oidc.audience(),
        "clientId": state.web.as_ref().map(|w| w.client_id.clone()),
        "scope": state.web.as_ref().map(|w| w.scope.clone()),
    }))
}

pub fn routes() -> Router<SharedState> {
    Router::new().route("/client-config", get(client_config))
}
