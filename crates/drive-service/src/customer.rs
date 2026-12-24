//! The storage that an account names for its own copy. The service writes the
//! vaults of that account there and no others, and never deletes. Each such
//! storage is written by a task of its own, so that a slow or dead one holds
//! up no other account.
//!
//! In the use `bucket` a revision becomes visible only after everything that
//! it needs is there; in the use `mirror` the copy follows the visible
//! history. The credentials are sealed in the database with a key from the
//! configuration, and leave this module only into the client that signs with
//! them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use drive_archive::{layout, Id};
use drive_protocol as wire;
use drive_protocol::account::{AccountInfo, OwnStorage, SetStorage};
use serde_json::json;
use sqlx::{PgPool, Row};
use tokio::sync::Semaphore;

use crate::accounts::{self, audit, Actor};
use crate::config::CUSTOMER_PREFIX;
use crate::problem::{Problem, Result};
use crate::replicate::{advance, copy_extra, Way};
use crate::storage::{open_outside, Marked, Place, StorageAdapter, MARK_KEY};
use crate::{outside, AppState, SharedState};

type Res<T> = std::result::Result<T, String>;

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

// -- the credentials ------------------------------------------------------------

const NONCE: usize = 24;

fn cipher(secret: &str) -> XChaCha20Poly1305 {
    let key = blake3::derive_key("drive customer storage credentials v1", secret.as_bytes());
    XChaCha20Poly1305::new(&key.into())
}

/// Seals credentials for one storage. They do not open for another one.
fn seal(secret: &str, target: &str, access: &str, key: &str) -> Res<Vec<u8>> {
    let mut nonce = [0u8; NONCE];
    getrandom::getrandom(&mut nonce).map_err(e)?;
    let text = json!([access, key]).to_string();
    let payload = Payload {
        msg: text.as_bytes(),
        aad: target.as_bytes(),
    };
    let sealed = cipher(secret)
        .encrypt(XNonce::from_slice(&nonce), payload)
        .map_err(|_| "the credentials could not be sealed")?;
    Ok([&nonce[..], &sealed].concat())
}

fn unseal(secret: &str, target: &str, sealed: &[u8]) -> Res<(String, String)> {
    let shut = "the credentials do not open with the storage_key of the configuration";
    let (nonce, sealed) = sealed.split_at_checked(NONCE).ok_or(shut)?;
    let payload = Payload {
        msg: sealed,
        aad: target.as_bytes(),
    };
    let text = cipher(secret)
        .decrypt(XNonce::from_slice(nonce), payload)
        .map_err(|_| shut)?;
    serde_json::from_slice(&text).map_err(|_| shut.to_string())
}

// -- setStorage and removeStorage ----------------------------------------------------

fn refused(why: impl Into<String>) -> Problem {
    Problem::new(StatusCode::UNPROCESSABLE_ENTITY, "storageRefused", why)
}

/// Reads where the storage is. The bucket and the folder become a part of an
/// address, so only plain names count.
fn place_of(req: &SetStorage, private: bool) -> Result<Place> {
    let of = |text: &str, more: &str| {
        text.bytes()
            .all(|b| b.is_ascii_alphanumeric() || more.as_bytes().contains(&b))
    };
    let endpoint = outside::endpoint(&req.endpoint, private).map_err(refused)?;
    let region = req.region.trim();
    if region.is_empty() || region.len() > 64 || !of(region, "-_") {
        return Err(refused("the region is not a name"));
    }
    let bucket = req.bucket.trim();
    if !(3..=63).contains(&bucket.len()) || !of(bucket, ".-") || bucket.starts_with('.') {
        return Err(refused("the bucket is not the name of a bucket"));
    }
    let prefix = req.prefix.trim().trim_matches('/');
    let parts_fit = prefix.is_empty()
        || prefix
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..");
    if prefix.len() > 256 || !of(prefix, "/._-") || !parts_fit {
        return Err(refused(
            "the folder has only letters, digits, dots, dashes and slashes",
        ));
    }
    Ok(Place {
        endpoint,
        region: region.into(),
        bucket: bucket.into(),
        prefix: prefix.into(),
    })
}

/// The identifier says nothing about the place, and one account cannot take
/// over what another one named.
fn target_id(account: &str, place: &Place) -> String {
    let text = json!([account, place.endpoint, place.bucket, place.prefix]).to_string();
    let hash = blake3::derive_key("drive customer storage identifier v1", text.as_bytes());
    format!("{CUSTOMER_PREFIX}{}", hex::encode(&hash[..16]))
}

/// How many storages are tried at once. Each try makes connections for a
/// stranger.
static TRIES: Semaphore = Semaphore::const_new(4);

/// Writes the mark, reads it back and lists it. Returns the mark.
async fn try_out(target: &Marked, id: &str) -> std::result::Result<String, String> {
    let bare = target.bare();
    let there = bare.read(MARK_KEY, 4096).await.map_err(e)?;
    let mark = match there {
        Some(bytes) => {
            let said: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
            if said["target"].as_str() != Some(id) {
                return Err(
                    "this folder is already the storage of something else; name another folder"
                        .into(),
                );
            }
            String::from_utf8(bytes.to_vec()).map_err(e)?
        }
        None => {
            let mark = json!({
                "about": "Names this storage for the drive service. Not part of the archive.",
                "target": id,
                "mark": Id::random().hex(),
            })
            .to_string();
            bare.write_new(MARK_KEY, mark.clone().into())
                .await
                .map_err(e)?;
            mark
        }
    };
    let back = bare.read(MARK_KEY, 4096).await.map_err(e)?;
    if back.as_deref() != Some(mark.as_bytes()) {
        return Err("the storage does not give back what was written".into());
    }
    let listed = bare
        .list_for_recovery("archive/", None, 1000)
        .await
        .map_err(e)?;
    if !listed.iter().any(|k| k == MARK_KEY) {
        return Err("the storage does not list what was written".into());
    }
    Ok(mark)
}

pub async fn set_storage(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<AccountInfo>> {
    let account = state.oidc.account(&headers).await?;
    let hosted = accounts::hosted(&state)?;
    accounts::must_have_storage(&state, &account).await?;
    let key = hosted.storage_key.as_deref().ok_or_else(|| {
        Problem::conflict(
            "storageNotOffered",
            "this service keeps no credentials for a storage of an account",
        )
    })?;
    // The text of the error could repeat a credential.
    let req: SetStorage = serde_json::from_slice(&body)
        .map_err(|_| Problem::bad_request("the body does not parse"))?;
    if !matches!(req.kind.as_str(), "bucket" | "mirror") {
        return Err(Problem::bad_request("the use is bucket or mirror"));
    }
    let place = place_of(&req, hosted.private_storage)?;
    let before = load(&state.db, &account.key).await?;
    let same = before.as_ref().filter(|b| b.place == place);
    let id = same.map_or_else(|| target_id(&account.key, &place), |b| b.id.clone());
    let (access, secret) = match (&req.access_key, &req.secret_key, same) {
        (Some(a), Some(s), _) if !a.is_empty() && !s.is_empty() => (a.clone(), s.clone()),
        (None, None, Some(b)) => unseal(key, &b.id, &b.credentials).map_err(refused)?,
        _ => return Err(refused("the storage needs an access key and a secret key")),
    };
    let _turn = TRIES.try_acquire().map_err(|_| {
        Problem::unavailable("busy", "other storages are being tried; try again soon", 5)
    })?;
    let (target, _) =
        open_outside(&id, &place, &access, &secret, hosted.private_storage).map_err(refused)?;
    let mark = tokio::time::timeout(Duration::from_secs(45), try_out(&target, &id))
        .await
        .map_err(|_| refused("the storage does not answer in time"))?
        .map_err(refused)?;
    let sealed = seal(key, &id, &access, &secret).map_err(Problem::internal)?;

    let mut tx = state.db.begin().await?;
    let row = accounts::row(&mut tx, &account.key, true).await?;
    let row = row.ok_or_else(Problem::not_found)?;
    forget_copies(&mut tx, &account.key, Some(&id)).await?;
    // A bucket counts from the first revision on when there is nothing to
    // fill it with. Otherwise it is filled first.
    sqlx::query(
        "INSERT INTO customer_targets (account, target_id, kind, place, credentials, mark, whole, \
         answered_at) VALUES ($1, $2, $3, $4, $5, $6, \
           NOT EXISTS (SELECT 1 FROM vaults WHERE account = $1), now()) \
         ON CONFLICT (account) DO UPDATE SET target_id = excluded.target_id, kind = excluded.kind, \
           place = excluded.place, credentials = excluded.credentials, mark = excluded.mark, \
           whole = excluded.whole OR customer_targets.whole \
             AND customer_targets.target_id = excluded.target_id \
             AND customer_targets.kind = excluded.kind, \
           set_at = clock_timestamp(), answered_at = now(), failing_since = NULL, error = NULL",
    )
    .bind(&account.key)
    .bind(&id)
    .bind(&req.kind)
    .bind(serde_json::to_value(&place).map_err(|x| Problem::internal(x.to_string()))?)
    .bind(sealed)
    .bind(mark)
    .execute(&mut *tx)
    .await?;
    let detail = json!({ "kind": req.kind, "target": id });
    audit(
        &mut tx,
        itself(&account),
        "setStorage",
        Some(&row.id),
        detail,
    )
    .await?;
    tx.commit().await?;
    state.customer_notify.notify_waiters();
    state.export_notify.notify_one();
    Ok(Json(accounts::info(&state, &account).await?))
}

fn itself(account: &crate::auth::Account) -> Actor<'_> {
    Actor {
        name: &account.key,
        role: "account",
    }
}

/// Forgets the copies at the storage of an account, unless it stays this one.
async fn forget_copies(
    tx: &mut sqlx::PgConnection,
    account: &str,
    keep: Option<&str>,
) -> std::result::Result<(), sqlx::Error> {
    for sql in [
        "DELETE FROM replicas WHERE target_id = (SELECT target_id FROM customer_targets \
           WHERE account = $1 AND target_id IS DISTINCT FROM $2)",
        "DELETE FROM missing_objects WHERE target_id = (SELECT target_id FROM customer_targets \
           WHERE account = $1 AND target_id IS DISTINCT FROM $2)",
        "DELETE FROM replica_progress WHERE target_id = (SELECT target_id FROM customer_targets \
           WHERE account = $1 AND target_id IS DISTINCT FROM $2)",
    ] {
        sqlx::query(sql)
            .bind(account)
            .bind(keep)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

pub async fn remove_storage(
    State(state): State<SharedState>,
    headers: HeaderMap,
) -> Result<Json<AccountInfo>> {
    let account = state.oidc.account(&headers).await?;
    accounts::hosted(&state)?;
    let mut tx = state.db.begin().await?;
    let row = accounts::row(&mut tx, &account.key, true).await?;
    let row = row.ok_or_else(Problem::not_found)?;
    forget_copies(&mut tx, &account.key, None).await?;
    let gone = sqlx::query("DELETE FROM customer_targets WHERE account = $1")
        .bind(&account.key)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if gone == 1 {
        audit(
            &mut tx,
            itself(&account),
            "removeStorage",
            Some(&row.id),
            json!({}),
        )
        .await?;
    }
    tx.commit().await?;
    state.customer_notify.notify_waiters();
    state.export_notify.notify_one();
    Ok(Json(accounts::info(&state, &account).await?))
}

// -- what clients see -------------------------------------------------------------------

/// A row of `customer_targets`.
#[derive(Clone)]
struct Named {
    account: String,
    id: String,
    kind: String,
    place: Place,
    credentials: Vec<u8>,
    mark: String,
    /// Changes with each change of the row by the account.
    set_at: i64,
}

const NAMED: &str = "SELECT account, target_id, kind, place, credentials, mark, \
     (extract(epoch FROM set_at) * 1000000)::bigint AS set_at FROM customer_targets";

fn named(r: &sqlx::postgres::PgRow) -> Option<Named> {
    Some(Named {
        account: r.get("account"),
        id: r.get("target_id"),
        kind: r.get("kind"),
        place: serde_json::from_value(r.get("place")).ok()?,
        credentials: r.get("credentials"),
        mark: r.get("mark"),
        set_at: r.get("set_at"),
    })
}

async fn load(db: &PgPool, account: &str) -> std::result::Result<Option<Named>, sqlx::Error> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!("{NAMED} WHERE account = $1")))
        .bind(account)
        .fetch_optional(db)
        .await?;
    Ok(row.as_ref().and_then(named))
}

/// Where the storage of an account is, for the kit and the first revision.
pub async fn location(state: &AppState, account: &str) -> Result<Option<(String, String)>> {
    Ok(load(&state.db, account).await?.map(|n| {
        let p = &n.place;
        let hint = drive_archive::kit::Location::s3(&p.bucket, &p.prefix, &p.endpoint, &p.region);
        (n.kind, hint)
    }))
}

/// The identifier of the storage of the owner of a vault.
pub async fn target_of(db: &PgPool, vault: Id) -> std::result::Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT t.target_id FROM customer_targets t JOIN vaults v USING (account) \
         WHERE v.vault_id = $1",
    )
    .bind(vault.0.as_slice())
    .fetch_optional(db)
    .await
}

/// What is still to be copied of the visible history of some vaults: objects
/// and bytes.
const OWED: &str = "SELECT count(*), coalesce(sum(c.length), 0)::bigint FROM vaults v \
     JOIN manifests m ON m.vault_id = v.vault_id AND m.visible \
     JOIN receipts c ON c.session_id = m.session_id AND c.deleted_at IS NULL \
     WHERE v.account = $1 AND ($4::bytea IS NULL OR v.vault_id = $4) \
       AND NOT EXISTS (SELECT 1 FROM replicas x WHERE x.target_id = $2 \
         AND x.key = $3 || encode(v.vault_id, 'hex') || '/' || encode(c.object_id, 'hex'))";

async fn owed(
    db: &mut sqlx::PgConnection,
    account: &str,
    target: &str,
    vault: Option<Id>,
) -> std::result::Result<(i64, i64), sqlx::Error> {
    sqlx::query_as(OWED)
        .bind(account)
        .bind(target)
        .bind(layout::OBJECTS_PREFIX)
        .bind(vault.map(|v| v.0.to_vec()))
        .fetch_one(db)
        .await
}

/// The storage of an account, without its credentials.
pub async fn shown(
    db: &mut sqlx::PgConnection,
    account: &str,
) -> std::result::Result<Option<OwnStorage>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT t.target_id, t.kind, t.place, t.whole, t.error, \
           extract(epoch FROM t.answered_at)::bigint AS answered, \
           extract(epoch FROM t.failing_since)::bigint AS failing, \
           (SELECT coalesce(sum(greatest(0, (SELECT coalesce(max(number), 0) FROM revisions r \
               WHERE r.vault_id = v.vault_id AND r.state = 'visible') - coalesce(p.covered, 0))), 0) \
             FROM vaults v LEFT JOIN replica_progress p ON p.vault_id = v.vault_id \
               AND p.target_id = t.target_id WHERE v.account = t.account)::bigint AS lag \
         FROM customer_targets t WHERE t.account = $1",
    )
    .bind(account)
    .fetch_optional(&mut *db)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let Ok(place) = serde_json::from_value::<Place>(r.get("place")) else {
        return Ok(None);
    };
    let id: String = r.get("target_id");
    let (objects, bytes) = owed(db, account, &id, None).await?;
    Ok(Some(OwnStorage {
        kind: r.get("kind"),
        endpoint: place.endpoint,
        region: place.region,
        bucket: place.bucket,
        prefix: place.prefix,
        whole: r.get("whole"),
        lag: r.get::<i64, _>("lag") as u64,
        pending_objects: objects as u64,
        pending_bytes: bytes as u64,
        answered_at: r.get::<Option<i64>, _>("answered").map(|t| t as u64),
        failing_since: r.get::<Option<i64>, _>("failing").map(|t| t as u64),
        problem: r.get("error"),
        target_id: id,
    }))
}

/// The line of the storage of the owner in the coverage of a vault.
pub async fn coverage(
    db: &mut sqlx::PgConnection,
    vault: Id,
    head: i64,
) -> Result<Option<wire::TargetCoverage>> {
    let row = sqlx::query(
        "SELECT t.account, t.target_id, t.place, t.error, \
           extract(epoch FROM t.failing_since)::bigint AS failing, \
           coalesce(p.covered, 0) AS covered, p.last_error, p.extra_error, p.confirmed_number, \
           p.confirmed_digest, extract(epoch FROM p.confirmed_at)::bigint AS at, \
           p.confirmed_device, p.confirmed_sampled, (SELECT count(*) FROM missing_objects m \
             WHERE m.vault_id = v.vault_id AND m.target_id = t.target_id) AS missing \
         FROM customer_targets t JOIN vaults v USING (account) \
         LEFT JOIN replica_progress p ON p.vault_id = v.vault_id AND p.target_id = t.target_id \
         WHERE v.vault_id = $1",
    )
    .bind(vault.0.as_slice())
    .fetch_optional(&mut *db)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let Ok(place) = serde_json::from_value::<Place>(r.get("place")) else {
        return Ok(None);
    };
    let id: String = r.get("target_id");
    let account: String = r.get("account");
    let (objects, bytes) = owed(db, &account, &id, Some(vault)).await?;
    // A bucket can hold a revision that is not visible yet.
    let covered = r.get::<i64, _>("covered").min(head);
    let confirmed = r
        .get::<Option<i64>, _>("confirmed_number")
        .map(|n| wire::Confirmation {
            number: n as u64,
            digest: hex::encode(
                r.get::<Option<Vec<u8>>, _>("confirmed_digest")
                    .unwrap_or_default(),
            ),
            at: r.get::<Option<i64>, _>("at").unwrap_or(0) as u64,
            device: hex::encode(
                r.get::<Option<Vec<u8>>, _>("confirmed_device")
                    .unwrap_or_default(),
            ),
            sampled: r.get::<Option<i64>, _>("confirmed_sampled").unwrap_or(0) as u64,
        });
    let failed = r
        .get::<Option<String>, _>("last_error")
        .or(r.get("extra_error"));
    Ok(Some(wire::TargetCoverage {
        role: "customer".into(),
        kind: "s3".into(),
        location: format!("s3://{}/{}", place.bucket, place.prefix),
        covered: covered as u64,
        lag: (head - covered) as u64,
        pending_objects: objects as u64,
        pending_bytes: bytes as u64,
        provisional: confirmed.as_ref().is_none_or(|c| c.number < covered as u64),
        confirmed,
        last_error: r
            .get::<Option<String>, _>("error")
            .or(failed.map(|_| COPY_FAILED.into())),
        failing_since: r.get::<Option<i64>, _>("failing").map(|t| t as u64),
        check: None,
        missing: r.get::<i64, _>("missing") as u64,
        extra_error: None,
        space: None,
        partial: false,
        state: "active".into(),
        drain: None,
        stored: None,
        quotas: Vec::new(),
        report: None,
        target_id: id,
    }))
}

const COPY_FAILED: &str = "a file could not be copied; the service tries again";

/// An account among several hears of its own vault and storage, and not how
/// the operator keeps the files of all.
pub fn of_one_account(mut c: wire::Coverage) -> wire::Coverage {
    for t in &mut c.targets {
        if t.role == "customer" {
            continue;
        }
        t.space = None;
        t.stored = None;
        t.quotas.clear();
        t.report = None;
        t.check = None;
        t.drain = None;
        t.last_error = None;
        t.extra_error = None;
        t.location.clear();
    }
    c.placement = None;
    c.database_backup = None;
    c
}

// -- the copies ------------------------------------------------------------------------

/// Ends a task when its storage goes, changes, or the loop breaks.
struct Running {
    set_at: i64,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Keeps one task for each storage of a customer.
pub async fn worker(state: SharedState) {
    if state.hosted.is_none() {
        return;
    }
    let mut running: HashMap<String, Running> = HashMap::new();
    loop {
        state.begin_round("customers");
        let changed = state.customer_notify.notified();
        match sqlx::query(NAMED).fetch_all(&state.db).await {
            Err(x) => tracing::warn!("the storages of customers: {x}"),
            Ok(rows) => {
                let now: Vec<Named> = rows.iter().filter_map(named).collect();
                running.retain(|id, r| {
                    let same = now.iter().any(|n| n.id == *id && n.set_at == r.set_at);
                    same && !r.task.is_finished()
                });
                for n in now {
                    if running.contains_key(&n.id) {
                        continue;
                    }
                    let (id, set_at) = (n.id.clone(), n.set_at);
                    let task = tokio::spawn(follow(state.clone(), n));
                    running.insert(id, Running { set_at, task });
                }
            }
        }
        tokio::select! {
            () = changed => {}
            () = tokio::time::sleep(Duration::from_secs(5)) => {}
        }
    }
}

/// Copies to one storage for as long as it is named.
async fn follow(state: SharedState, n: Named) {
    // The task before held them, and is gone.
    let free = sqlx::query(
        "UPDATE replica_progress SET lease_until = NULL, attempts = 0 WHERE target_id = $1",
    )
    .bind(&n.id)
    .execute(&state.db)
    .await;
    if let Err(x) = free {
        tracing::warn!("the storage {}: {x}", n.id);
    }
    let opened = open(&state, &n);
    loop {
        let changed = state.customer_notify.notified();
        let result = match &opened {
            Ok((target, said)) => round(&state, &n, target, said).await,
            Err(why) => Err(why.clone()),
        };
        if let Err(x) = note(&state, &n, result).await {
            tracing::warn!("the storage {}: {x}", n.id);
        }
        tokio::select! {
            () = changed => {}
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
    }
}

type Opened = (Arc<dyn StorageAdapter>, Arc<Mutex<String>>);

fn open(state: &AppState, n: &Named) -> Res<Opened> {
    let hosted = state.hosted.as_ref().ok_or("no accounts")?;
    let key = hosted
        .storage_key
        .as_deref()
        .ok_or("the service lacks the key for these credentials")?;
    let (access, secret) = unseal(key, &n.id, &n.credentials)?;
    let private = hosted.private_storage;
    // The rule may be stricter than when the storage was named.
    outside::endpoint(&n.place.endpoint, private)?;
    let (target, said) = open_outside(&n.id, &n.place, &access, &secret, private)?;
    target.expect(n.mark.clone().into());
    Ok((Arc::new(target), said))
}

/// Brings every vault of the account up to date. The error is one sentence.
async fn round(
    state: &AppState,
    n: &Named,
    target: &Arc<dyn StorageAdapter>,
    said: &Mutex<String>,
) -> Res<()> {
    said.lock().expect("said").clear();
    let way = Way {
        ahead: n.kind == "bucket",
        whole: true,
        pause: 10.0,
    };
    let vaults: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT vault_id FROM vaults WHERE account = $1 ORDER BY vault_id")
            .bind(&n.account)
            .fetch_all(&state.db)
            .await
            .map_err(|x| hidden(n, x))?;
    let mut failed = false;
    for v in vaults {
        let vault = Id::from_slice(&v).map_err(|x| x.message)?;
        failed |= advance(state, vault, target, way).await.is_err();
        state.export_notify.notify_one();
        if let Err(x) = copy_extra(state, vault, target).await {
            tracing::debug!("the storage {}: {x}", n.id);
            failed = true;
        }
    }
    let probe = target.probe().await;
    let said = said.lock().expect("said").clone();
    match (probe, said.is_empty()) {
        (Err(x), true) => Err(marked(&x.to_string())),
        (_, false) => Err(said),
        (Ok(()), true) if failed => Err(COPY_FAILED.into()),
        (Ok(()), true) => Ok(()),
    }
}

/// The failure of a mark, without the identifier in front.
fn marked(text: &str) -> String {
    if text.contains("mark") {
        "the storage does not show the mark of this service; is it still the same bucket?".into()
    } else {
        "the storage does not answer".into()
    }
}

/// A failure of the service itself, which is for its log alone.
fn hidden(n: &Named, x: impl std::fmt::Display) -> String {
    tracing::warn!("the storage {}: {x}", n.id);
    COPY_FAILED.into()
}

/// Keeps how the last round ended. A bucket counts from the moment in which
/// it held everything that is visible.
async fn note(state: &AppState, n: &Named, result: Res<()>) -> Res<()> {
    let error = result.err();
    sqlx::query(
        "UPDATE customer_targets t SET error = $3, \
           answered_at = CASE WHEN $3::text IS NULL THEN now() ELSE answered_at END, \
           failing_since = CASE WHEN $3::text IS NULL THEN NULL \
             ELSE coalesce(failing_since, now()) END, \
           whole = whole OR ($3::text IS NULL AND NOT EXISTS (SELECT 1 FROM vaults v \
             JOIN revisions r ON r.vault_id = v.vault_id AND r.state = 'visible' \
             LEFT JOIN replica_progress p ON p.vault_id = v.vault_id AND p.target_id = t.target_id \
             WHERE v.account = t.account AND r.number > coalesce(p.covered, 0))) \
         WHERE t.account = $1 AND t.target_id = $2",
    )
    .bind(&n.account)
    .bind(&n.id)
    .bind(error)
    .execute(&state.db)
    .await
    .map_err(e)?;
    Ok(())
}

/// A condition on `export_jobs`: the storage of the customer is a part of the
/// publication and does not hold the revision yet.
pub const WAITS: &str = "EXISTS (SELECT 1 FROM vaults v JOIN customer_targets t \
     ON t.account = v.account AND t.kind = 'bucket' AND t.whole \
     LEFT JOIN replica_progress p ON p.vault_id = v.vault_id AND p.target_id = t.target_id \
     WHERE v.vault_id = export_jobs.vault_id AND coalesce(p.covered, 0) < export_jobs.number)";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_open_only_with_the_key_and_for_their_storage() {
        let sealed = seal("a key of the operator", "customer-1", "access", "secret").unwrap();
        for part in ["access", "secret"] {
            assert!(!sealed.windows(part.len()).any(|w| w == part.as_bytes()));
        }
        let open = unseal("a key of the operator", "customer-1", &sealed).unwrap();
        assert_eq!(open, ("access".into(), "secret".into()));
        assert!(unseal("another key", "customer-1", &sealed).is_err());
        assert!(unseal("a key of the operator", "customer-2", &sealed).is_err());
        assert!(unseal("a key of the operator", "customer-1", &sealed[..20]).is_err());
    }

    #[test]
    fn a_place_never_leaves_its_bucket() {
        let place = |bucket: &str, prefix: &str| {
            place_of(
                &SetStorage {
                    kind: "mirror".into(),
                    endpoint: "https://s3.example.com".into(),
                    region: "eu-1".into(),
                    bucket: bucket.into(),
                    prefix: prefix.into(),
                    access_key: None,
                    secret_key: None,
                },
                false,
            )
        };
        assert_eq!(place("my-bucket", "/a/b/").unwrap().prefix, "a/b");
        for (bucket, prefix) in [
            ("../x", ""),
            ("a/b", ""),
            ("a?b=c", ""),
            ("bucket", "a/../../b"),
            ("bucket", "a//b"),
            ("bucket", "a%2f"),
            ("bucket", "a?x"),
        ] {
            assert!(place(bucket, prefix).is_err(), "{bucket} {prefix}");
        }
    }
}
