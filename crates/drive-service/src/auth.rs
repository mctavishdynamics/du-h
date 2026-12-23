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
use tokio::sync::RwLock;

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
}

/// The verifier of account sessions.
pub struct Oidc {
    config: Identity,
    http: reqwest::Client,
    keys: RwLock<(HashMap<String, DecodingKey>, Option<Instant>)>,
}

impl Oidc {
    pub fn new(config: Identity) -> Self {
        Self {
            config,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .expect("an HTTP client"),
            keys: RwLock::new((HashMap::new(), None)),
        }
    }

    pub fn issuer(&self) -> &str {
        &self.config.issuer
    }

    pub fn audience(&self) -> &str {
        &self.config.audience
    }

    async fn jwks_uri(&self) -> std::result::Result<String, String> {
        if let Some(u) = &self.config.jwks_uri {
            return Ok(u.clone());
        }
        #[derive(Deserialize)]
        struct Discovery {
            jwks_uri: String,
        }
        let url = format!(
            "{}/.well-known/openid-configuration",
            self.config.issuer.trim_end_matches('/')
        );
        let d: Discovery = self
            .http
            .get(&url)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| format!("identity provider discovery: {e}"))?
            .json()
            .await
            .map_err(|e| format!("identity provider discovery: {e}"))?;
        Ok(d.jwks_uri)
    }

    /// Fetches the keys again, at most once in 30 seconds.
    async fn refresh(&self) -> std::result::Result<(), String> {
        {
            let keys = self.keys.read().await;
            if keys
                .1
                .is_some_and(|t| t.elapsed() < Duration::from_secs(30))
            {
                return Ok(());
            }
        }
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
        *self.keys.write().await = (map, Some(Instant::now()));
        Ok(())
    }

    /// Verifies the bearer token of a request.
    pub async fn account(&self, headers: &HeaderMap) -> Result<Account> {
        let token = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .ok_or_else(|| Problem::unauthorized("the request carries no account session"))?;
        let header = decode_header(token)
            .map_err(|_| Problem::unauthorized("the account session does not parse"))?;
        let kid = header
            .kid
            .clone()
            .ok_or_else(|| Problem::unauthorized("the account session names no key"))?;
        let mut key = self.keys.read().await.0.get(&kid).cloned();
        if key.is_none() {
            self.refresh()
                .await
                .map_err(|e| Problem::unavailable("identityProviderUnavailable", e, 5))?;
            key = self.keys.read().await.0.get(&kid).cloned();
        }
        let key = key.ok_or_else(|| Problem::unauthorized("the account session key is unknown"))?;
        let mut validation = Validation::new(header.alg);
        validation.set_issuer(&[&self.config.issuer]);
        validation.set_audience(&[&self.config.audience]);
        validation.leeway = 30;
        let data = decode::<Claims>(token, &key, &validation)
            .map_err(|e| Problem::unauthorized(format!("the account session is not valid: {e}")))?;
        Ok(Account {
            key: format!("{}|{}", self.config.issuer, data.claims.sub),
            subject: data.claims.sub,
        })
    }

    /// The owner subject of a self-hosted deployment, when configured.
    pub fn owner_subject(&self) -> Option<&str> {
        self.config.owner_subject.as_deref()
    }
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
        if self.time.abs_diff(now) > skew {
            return Err(Problem::unauthorized(
                "the signature time is too far from the service clock",
            ));
        }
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
        sqlx::query("DELETE FROM device_nonces WHERE expires_at < now()")
            .execute(db)
            .await?;
        let inserted = sqlx::query(
            "INSERT INTO device_nonces (device_id, nonce, expires_at) \
             VALUES ($1, $2, now() + make_interval(secs => $3)) ON CONFLICT DO NOTHING",
        )
        .bind(self.device.0.as_slice())
        .bind(&self.nonce)
        .bind((2 * skew) as f64)
        .execute(db)
        .await?
        .rows_affected();
        if inserted == 0 {
            return Err(Problem::unauthorized("the nonce was used before"));
        }
        Ok(())
    }
}
