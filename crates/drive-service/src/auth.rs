//! Authentication: an account session from the OpenID Connect identity
//! provider, and for every request that acts for a device, a device
//! signature that the vault's own grants verify. Authentication identifies
//! an account; it never unlocks a vault.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, Method};
use drive_archive::Id;
use drive_protocol::headers;
use ed25519_dalek::{Signature, VerifyingKey};
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{decode, decode_header, DecodingKey, Validation};
use serde::Deserialize;
use sqlx::PgPool;
use tokio::sync::{Mutex, RwLock};

use crate::config::Identity;
use crate::problem::{Problem, Result};

/// The account of a verified session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// The issuer and the subject, as one stable key.
    pub key: String,
    pub subject: String,
}

#[derive(Debug, Deserialize)]
struct Claims {
    sub: String,
    #[serde(default)]
    nonce: Option<String>,
}

tokio::task_local! {
    /// When the headers of the request that this task answers arrived, in
    /// Unix seconds.
    pub static ARRIVED: u64;
    /// The account that `lib::signed_in` found before the body was read.
    pub static SIGNED_IN: Account;
}

/// The longest time that a request body may take. On a slow line a segment
/// needs minutes, so sessions and signatures are judged by the time at
/// which their request arrived.
const BODY_SECONDS: u64 = 3600;

/// How long ago the request arrived.
fn since_arrival() -> u64 {
    let now = crate::now();
    now.saturating_sub(ARRIVED.try_with(|t| *t).unwrap_or(now))
}

#[derive(Clone, Debug, Deserialize)]
pub struct Discovery {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
}

/// The cookie of a web session.
pub const SESSION_COOKIE: &str = "drive_session";

/// The value of a cookie of a request.
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// The CSRF proof of a session. Only the page of this origin can read it,
/// and it does not reveal the session.
pub fn csrf_of(session: &str) -> String {
    blake3::Hash::from(blake3::derive_key(
        "drive web session csrf v1",
        session.as_bytes(),
    ))
    .to_hex()
    .to_string()
}

/// The signing keys of the identity provider, as it last gave them.
#[derive(Default)]
struct Keys {
    map: HashMap<String, DecodingKey>,
    /// When they arrived.
    at: Option<Instant>,
    /// When they were last asked for, and what went wrong then.
    tried: Option<Instant>,
    problem: Option<String>,
}

/// The shortest time between two questions for the keys.
const ASK_AGAIN: Duration = Duration::from_secs(30);
/// How long known keys count while the provider does not answer.
const KEYS_LAST: Duration = Duration::from_secs(24 * 3600);
const DISCOVERY_LASTS: Duration = Duration::from_secs(3600);

/// The verifier of account sessions.
pub struct Oidc {
    config: Identity,
    db: PgPool,
    idle: f64,
    absolute: f64,
    pub(crate) http: reqwest::Client,
    keys: RwLock<Keys>,
    /// How old the keys may be before they are asked for again.
    fresh: Duration,
    /// Held while the provider is asked, so that it is asked once.
    asking: Mutex<()>,
    discovered: Mutex<Option<(Discovery, Instant)>>,
}

impl Oidc {
    pub fn new(config: Identity, db: PgPool, limits: &crate::config::Limits) -> Self {
        Self {
            config,
            db,
            idle: limits.web_idle_seconds as f64,
            absolute: limits.web_absolute_seconds as f64,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .expect("an HTTP client"),
            keys: RwLock::default(),
            fresh: Duration::from_secs(limits.identity_keys_seconds),
            asking: Mutex::default(),
            discovered: Mutex::default(),
        }
    }

    pub fn issuer(&self) -> &str {
        &self.config.issuer
    }

    pub fn audience(&self) -> &str {
        &self.config.audience
    }

    pub fn desktop_client(&self) -> Option<&str> {
        self.config.desktop_client_id.as_deref()
    }

    /// The addresses of the identity provider, asked for once an hour.
    pub async fn discovery(&self) -> std::result::Result<Discovery, String> {
        let mut kept = self.discovered.lock().await;
        if let Some((d, at)) = kept.as_ref() {
            if at.elapsed() < DISCOVERY_LASTS {
                return Ok(d.clone());
            }
        }
        let d = self.ask_discovery().await?;
        *kept = Some((d.clone(), Instant::now()));
        Ok(d)
    }

    async fn ask_discovery(&self) -> std::result::Result<Discovery, String> {
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.config.issuer.trim_end_matches('/')
        );
        self.http
            .get(&url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("identity provider discovery: {e}"))?
            .json()
            .await
            .map_err(|e| format!("identity provider discovery: {e}"))
    }

    async fn jwks_uri(&self) -> std::result::Result<String, String> {
        match &self.config.jwks_uri {
            Some(u) => Ok(u.clone()),
            None => Ok(self.discovery().await?.jwks_uri),
        }
    }

    /// Asks for the keys again, unless that was tried a moment ago. Many
    /// requests at once cause one question, also while it fails.
    async fn refresh(&self) {
        let _asking = self.asking.lock().await;
        let pause = ASK_AGAIN.min(self.fresh);
        let tried = self.keys.read().await.tried;
        if tried.is_some_and(|t| t.elapsed() < pause) {
            return;
        }
        let got = self.ask_keys().await;
        let mut keys = self.keys.write().await;
        keys.tried = Some(Instant::now());
        match got {
            Ok(map) => {
                keys.map = map;
                keys.at = keys.tried;
                keys.problem = None;
            }
            Err(e) => {
                tracing::warn!("{e}");
                keys.problem = Some(e);
            }
        }
    }

    async fn ask_keys(&self) -> std::result::Result<HashMap<String, DecodingKey>, String> {
        let uri = self.jwks_uri().await?;
        let set: JwkSet = self
            .http
            .get(&uri)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("identity provider keys: {e}"))?
            .json()
            .await
            .map_err(|e| format!("identity provider keys: {e}"))?;
        let mut map = HashMap::new();
        for jwk in &set.keys {
            let Some(kid) = jwk.common.key_id.clone() else {
                continue;
            };
            if let Ok(key) = DecodingKey::from_jwk(jwk) {
                map.insert(kid, key);
            }
        }
        Ok(map)
    }

    /// The key that a token names. A key that the provider took back stops
    /// counting when the keys are asked for again; while the provider does
    /// not answer, the known ones last a day.
    async fn key(&self, kid: &str) -> Result<DecodingKey> {
        let look = |keys: &Keys, limit: Duration| {
            keys.map
                .get(kid)
                .filter(|_| keys.at.is_some_and(|t| t.elapsed() < limit))
                .cloned()
        };
        if let Some(key) = look(&*self.keys.read().await, self.fresh) {
            return Ok(key);
        }
        self.refresh().await;
        let keys = self.keys.read().await;
        match (look(&keys, KEYS_LAST), &keys.problem) {
            (Some(key), _) => Ok(key),
            (None, Some(e)) => Err(Problem::unavailable(
                "identityProviderUnavailable",
                e.clone(),
                5,
            )),
            (None, None) => Err(Problem::unauthorized("the account session key is unknown")),
        }
    }

    /// The account of a request: from the bearer token of the desktop, or
    /// from the session cookie of the browser client with its CSRF proof.
    pub async fn account(&self, headers: &HeaderMap) -> Result<Account> {
        if let Ok(known) = SIGNED_IN.try_with(Clone::clone) {
            return Ok(known);
        }
        if let Some(v) = headers.get(axum::http::header::AUTHORIZATION) {
            let token = v
                .to_str()
                .ok()
                .and_then(|v| v.strip_prefix("Bearer "))
                .ok_or_else(|| Problem::unauthorized("the account session does not parse"))?;
            return Ok(self.verify(token, &self.config.audience).await?.0);
        }
        let session = cookie(headers, SESSION_COOKIE)
            .ok_or_else(|| Problem::unauthorized("the request carries no account session"))?;
        let proof = headers
            .get(drive_protocol::headers::CSRF)
            .map(|v| v.as_bytes())
            .unwrap_or(b"");
        if !same(proof, csrf_of(session).as_bytes()) {
            return Err(Problem::unauthorized(
                "the request does not prove that it comes from the client's page",
            ));
        }
        self.web_session(session).await
    }

    /// The account of a web session that has not ended.
    pub async fn web_session(&self, session: &str) -> Result<Account> {
        let row: Option<(String, String)> = sqlx::query_as(
            // The time of the last request is kept to the minute, or finer for
            // a short limit, so that not every request writes.
            "WITH live AS (SELECT account, subject FROM web_sessions WHERE digest = $1 \
               AND last_seen > now() - make_interval(secs => $2) \
               AND created_at > now() - make_interval(secs => $3)), \
             seen AS (UPDATE web_sessions SET last_seen = now() WHERE digest = $1 \
               AND EXISTS (SELECT 1 FROM live) \
               AND last_seen < now() - make_interval(secs => least(60, $2 / 10))) \
             SELECT account, subject FROM live",
        )
        .bind(blake3::hash(session.as_bytes()).as_bytes().as_slice())
        .bind(self.idle)
        .bind(self.absolute)
        .fetch_optional(&self.db)
        .await?;
        row.map(|(key, subject)| Account { key, subject })
            .ok_or_else(|| Problem::unauthorized("the account session ended"))
    }

    /// Verifies a token of the identity provider for `audience`; also
    /// returns its nonce.
    pub async fn verify(&self, token: &str, audience: &str) -> Result<(Account, Option<String>)> {
        let header = decode_header(token)
            .map_err(|_| Problem::unauthorized("the account session does not parse"))?;
        let kid = header
            .kid
            .clone()
            .ok_or_else(|| Problem::unauthorized("the account session names no key"))?;
        let key = self.key(&kid).await?;
        let mut validation = Validation::new(header.alg);
        validation.set_issuer(&[&self.config.issuer]);
        validation.set_audience(&[audience]);
        // A claim that is not there would otherwise count as right.
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.validate_nbf = true;
        validation.leeway = 30 + since_arrival().min(BODY_SECONDS);
        let data = decode::<Claims>(token, &key, &validation)
            .map_err(|e| Problem::unauthorized(format!("the account session is not valid: {e}")))?;
        Ok((
            Account {
                key: account_key(&self.config.issuer, &data.claims.sub),
                subject: data.claims.sub,
            },
            data.claims.nonce,
        ))
    }

    /// The owner subject of a self-hosted deployment, when configured.
    pub fn owner_subject(&self) -> Option<&str> {
        self.config.owner_subject.as_deref()
    }
}

/// Deletes the nonces that are too old to come again. The primary key alone
/// refuses a replay, so no request waits for this.
pub async fn forget_nonces(db: &PgPool) -> std::result::Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM device_nonces WHERE expires_at < now()")
        .execute(db)
        .await?;
    Ok(())
}

/// Compares two secrets in constant time.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |n, (x, y)| n | (x ^ y)) == 0
}

/// The device headers of a request, before verification.
pub struct DeviceClaim {
    pub device: Id,
    time: u64,
    nonce: Vec<u8>,
    signature: Signature,
}

impl DeviceClaim {
    pub fn from_headers(headers: &HeaderMap) -> Result<Self> {
        let get = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| Problem::unauthorized("the request carries no device signature"))
        };
        let device = Id::parse_hex(get(headers::DEVICE)?)
            .map_err(|_| Problem::unauthorized("the device identifier does not parse"))?;
        let time = get(headers::TIME)?
            .parse()
            .map_err(|_| Problem::unauthorized("the signature time does not parse"))?;
        let nonce = hex::decode(get(headers::NONCE)?)
            .ok()
            .filter(|n| n.len() == 16)
            .ok_or_else(|| Problem::unauthorized("the nonce is not 16 bytes of hex"))?;
        let sig = drive_protocol::b64::decode(get(headers::SIGNATURE)?)
            .ok()
            .and_then(|b| <[u8; 64]>::try_from(b.as_slice()).ok())
            .ok_or_else(|| Problem::unauthorized("the device signature does not parse"))?;
        Ok(Self {
            device,
            time,
            nonce,
            signature: Signature::from_bytes(&sig),
        })
    }

    /// Checks the time of the signature against the clock, which needs no
    /// key and no body.
    pub fn timely(&self, now: u64, skew: u64) -> Result<()> {
        let waited = since_arrival();
        if waited > BODY_SECONDS || self.time.abs_diff(now - waited) > skew {
            return Err(Problem::unauthorized(
                "the signature time is too far from the service clock",
            ));
        }
        Ok(())
    }

    /// Checks the signature with `key`, the time against the clock and the
    /// nonce against every nonce this device used.
    #[allow(clippy::too_many_arguments)]
    pub async fn verify(
        &self,
        db: &PgPool,
        key: &[u8; 32],
        method: &Method,
        path_and_query: &str,
        body: &[u8],
        now: u64,
        skew: u64,
    ) -> Result<()> {
        self.timely(now, skew)?;
        let message = drive_protocol::signing_message(
            method.as_str(),
            path_and_query,
            &blake3::hash(body).to_hex(),
            &self.device.hex(),
            self.time,
            &hex::encode(&self.nonce),
        );
        let vk = VerifyingKey::from_bytes(key)
            .map_err(|_| Problem::unauthorized("the device key is not valid"))?;
        vk.verify_strict(&message, &self.signature)
            .map_err(|_| Problem::unauthorized("the device signature does not verify"))?;
        let inserted = sqlx::query(
            "INSERT INTO device_nonces (device_id, nonce, expires_at) \
             VALUES ($1, $2, now() + make_interval(secs => $3)) ON CONFLICT DO NOTHING",
        )
        .bind(self.device.0.as_slice())
        .bind(&self.nonce)
        .bind((2 * skew + BODY_SECONDS) as f64)
        .execute(db)
        .await?
        .rows_affected();
        if inserted == 0 {
            return Err(Problem::unauthorized("the nonce was used before"));
        }
        Ok(())
    }
}

/// How the database names an account.
pub(crate) fn account_key(issuer: &str, subject: &str) -> String {
    format!("{issuer}|{subject}")
}
