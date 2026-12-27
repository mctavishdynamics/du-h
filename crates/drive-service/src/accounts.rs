//! Accounts with storage of their own: how one comes, waits, is suspended and
//! ends. Nothing here gives a key, a grant or the reading of a catalog.
//!
//! A deployment takes several accounts only when its configuration says so.
//! Without that there is one owner, and this module only answers what the
//! service holds about the account.

use std::collections::BTreeSet;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use drive_archive::{layout, Digest, Id};
use drive_protocol::account as wire;
use serde_json::{json, Value};
use sqlx::Row;

use crate::auth::{account_key, Account};
use crate::config;
use crate::problem::{Problem, Result};
use crate::{fault, AppState, SharedState};

type Res<T> = std::result::Result<T, String>;
type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

/// What a deployment with several accounts is configured to do.
pub struct Hosted {
    /// The accounts with the role from the configuration.
    pub administrators: BTreeSet<String>,
    pub quota_bytes: u64,
    pub invitation_days: i32,
    pub closure_days: i32,
    /// Seals the credentials of the storages of customers.
    pub storage_key: Option<String>,
    pub private_storage: bool,
}

impl Hosted {
    pub fn new(config: &config::Config) -> Res<Option<Self>> {
        let Some(a) = &config.accounts else {
            return Ok(None);
        };
        let key = |s: &String| account_key(&config.identity.issuer, s);
        Ok(Some(Self {
            administrators: a.administrators.iter().map(key).collect(),
            quota_bytes: a.quota_bytes.unwrap_or(config.limits.quota_bytes),
            invitation_days: a.invitation_days.min(3650) as i32,
            closure_days: a.closure_days.min(3650) as i32,
            storage_key: a.storage_key.as_ref().map(|s| s.value()).transpose()?,
            private_storage: a.private_storage,
        }))
    }
}

/// The deployment, when it takes several accounts.
pub fn hosted(state: &AppState) -> Result<&Hosted> {
    state.hosted.as_ref().ok_or_else(|| {
        Problem::conflict(
            "notHosted",
            "this service has one owner; it has no accounts to invite, suspend or close",
        )
    })
}

/// The row of an account that has storage here.
#[derive(Clone, Debug)]
pub struct Standing {
    pub id: Vec<u8>,
    pub quota: Option<i64>,
    pub suspended: bool,
    pub closing: Option<wire::Closing>,
}

const ROW: &str = "SELECT account_id, quota_bytes, suspended_at IS NOT NULL AS suspended, \
     extract(epoch FROM closing_since)::bigint AS since, \
     extract(epoch FROM close_after)::bigint AS after, closing_by \
     FROM accounts WHERE account = $1 AND closed_at IS NULL";

/// The account when it has storage here; `lock` holds it until the end of the
/// transaction.
pub async fn row(
    db: &mut sqlx::PgConnection,
    account: &str,
    lock: bool,
) -> std::result::Result<Option<Standing>, sqlx::Error> {
    let sql = if lock {
        format!("{ROW} FOR UPDATE")
    } else {
        ROW.to_string()
    };
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(account)
        .fetch_optional(db)
        .await?;
    Ok(row.map(|r| Standing {
        id: r.get("account_id"),
        quota: r.get("quota_bytes"),
        suspended: r.get("suspended"),
        closing: r.get::<Option<i64>, _>("since").map(|since| wire::Closing {
            since: since as u64,
            after: r.get::<Option<i64>, _>("after").unwrap_or(since) as u64,
            by: r.get::<Option<String>, _>("closing_by").unwrap_or_default(),
        }),
    }))
}

/// The state of an account as clients show it.
pub fn state_of(row: Option<&Standing>) -> &'static str {
    match row {
        None => "none",
        Some(r) if r.closing.is_some() => "closing",
        Some(r) if r.suspended => "suspended",
        Some(_) => "active",
    }
}

/// Refuses what would store something new in a vault whose owner is suspended
/// or waits for the closure. A member of a folder learns that the storage takes
/// nothing, and not why.
pub async fn may_store(state: &AppState, vault: Id, headers: &HeaderMap) -> Result<()> {
    let Some((now, owner)) = held(state, vault).await? else {
        return Ok(());
    };
    let asks = state.oidc.account(headers).await?;
    storing(now, owner != asks.key)
}

/// The same for a program of the deployment, which has no account.
pub async fn may_store_for(state: &AppState, vault: Id) -> Result<()> {
    match held(state, vault).await? {
        Some((now, _)) => storing(now, true),
        None => Ok(()),
    }
}

/// Whether the account of a vault takes nothing new, and whose it is.
async fn held(state: &AppState, vault: Id) -> Result<Option<(&'static str, String)>> {
    let row: Option<(String, bool, bool)> = sqlx::query_as(
        "SELECT v.account, a.suspended_at IS NOT NULL, a.closing_since IS NOT NULL FROM vaults v \
         JOIN accounts a ON a.account = v.account AND a.closed_at IS NULL WHERE v.vault_id = $1",
    )
    .bind(vault.0.as_slice())
    .fetch_optional(&state.db)
    .await?;
    Ok(match row {
        Some((owner, _, true)) => Some(("closing", owner)),
        Some((owner, true, _)) => Some(("suspended", owner)),
        _ => None,
    })
}

fn storing(now: &str, member: bool) -> Result<()> {
    let refuse = |code, why: &str| Err(Problem::new(StatusCode::FORBIDDEN, code, why));
    match now {
        "suspended" | "closing" if member => refuse(
            "ownerStorageClosed",
            "the storage of the owner of this folder takes nothing new",
        ),
        "suspended" => refuse(
            "accountSuspended",
            "this account is suspended: it reads and exports, and stores nothing new",
        ),
        "closing" => refuse(
            "accountClosing",
            "this account waits for its closure: it reads and exports, and stores nothing new",
        ),
        _ => Ok(()),
    }
}

/// What all vaults of the owner may store together, where accounts have a
/// quota; none on a deployment of one owner.
pub async fn quota_of(
    state: &AppState,
    db: &mut sqlx::PgConnection,
    vault: Id,
) -> Result<Option<u64>> {
    let Some(hosted) = &state.hosted else {
        return Ok(None);
    };
    let own: Option<Option<i64>> = sqlx::query_scalar(
        "SELECT a.quota_bytes FROM accounts a JOIN vaults v ON v.account = a.account \
         WHERE v.vault_id = $1",
    )
    .bind(vault.0.as_slice())
    .fetch_optional(db)
    .await?;
    Ok(Some(
        own.flatten()
            .map_or(hosted.quota_bytes, |q| q.max(0) as u64),
    ))
}

/// The account must have storage of its own here to learn where the storage is
/// or to create a vault.
pub async fn must_have_storage(state: &AppState, account: &Account) -> Result<()> {
    let mut db = state.db.acquire().await?;
    if row(&mut db, &account.key, false).await?.is_none() {
        return Err(denied());
    }
    Ok(())
}

fn denied() -> Problem {
    Problem::new(
        StatusCode::FORBIDDEN,
        "accountDenied",
        "this account has no storage here; whoever runs the service can invite it",
    )
}

/// In the transaction that creates a vault. It holds the row, so that a
/// closure at the same time sees the vault or is seen.
pub async fn for_new_vault(state: &AppState, tx: &mut Tx<'_>, account: &Account) -> Result<()> {
    if state.hosted.is_none() {
        add(tx, &account.key).await?;
    }
    let row = row(tx, &account.key, true).await?;
    if row.is_none() {
        return Err(denied());
    }
    storing(state_of(row.as_ref()), false)
}

/// Lists an account with storage that is not listed yet.
pub async fn add(
    db: &mut sqlx::PgConnection,
    account: &str,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO accounts (account, account_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(account)
    .bind(Id::random().0.as_slice())
    .execute(db)
    .await?;
    Ok(())
}

/// Moves the storage of an account to another subject, as after the loss of
/// the identity provider. The states and the storage of the customer go along.
pub async fn move_to(db: &mut sqlx::PgConnection, from: &str, to: &str) -> Res<()> {
    let there = row(db, to, false).await.map_err(e)?;
    if there.is_some() {
        // Both had vaults. The one that stays keeps its own state; the storage
        // of the other one covers vaults of two accounts from here on.
        let both: bool = sqlx::query_scalar(
            "SELECT count(*) = 2 FROM customer_targets WHERE account IN ($1, $2)",
        )
        .bind(from)
        .bind(to)
        .fetch_one(&mut *db)
        .await
        .map_err(e)?;
        if both {
            return Err("both accounts have a storage of their own; remove one first".into());
        }
        let waits: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE account IN ($1, $2) \
               AND closing_since IS NOT NULL)",
        )
        .bind(from)
        .bind(to)
        .fetch_one(&mut *db)
        .await
        .map_err(e)?;
        if waits {
            return Err("one of the accounts waits for its closure; take that back first".into());
        }
    }
    for sql in [
        "UPDATE customer_targets SET account = $2 WHERE account = $1",
        "DELETE FROM accounts WHERE account = $2 AND closed_at IS NOT NULL",
        "UPDATE accounts SET account = $2 WHERE account = $1 AND NOT EXISTS (SELECT 1 \
           FROM accounts o WHERE o.account = $2)",
        "DELETE FROM accounts WHERE account = $1",
        "INSERT INTO administrators SELECT $2, since FROM administrators WHERE account = $1 \
           ON CONFLICT DO NOTHING",
        "DELETE FROM administrators WHERE account = $1 AND $2::text IS NOT NULL",
    ] {
        let q = sqlx::query(sql).bind(from);
        let q = if sql.contains("$2") { q.bind(to) } else { q };
        q.execute(&mut *db).await.map_err(e)?;
    }
    Ok(())
}

/// At the start: the owner that the configuration names has storage here.
pub async fn begin(state: &AppState) -> Res<()> {
    let owner = state.oidc.owner_subject();
    let (Some(_), Some(owner)) = (&state.hosted, owner) else {
        return Ok(());
    };
    let mut db = state.db.acquire().await.map_err(e)?;
    add(&mut db, &account_key(state.oidc.issuer(), owner))
        .await
        .map_err(e)
}

// -- the audit record -----------------------------------------------------------

/// Who changes something, for the audit record.
#[derive(Clone, Copy)]
pub struct Actor<'a> {
    pub name: &'a str,
    /// `account`, `administrator`, `command` or `service`.
    pub role: &'static str,
}

impl<'a> Actor<'a> {
    pub const COMMAND: Actor<'static> = Actor {
        name: "server",
        role: "command",
    };
    const SERVICE: Actor<'static> = Actor {
        name: "server",
        role: "service",
    };

    fn itself(account: &'a Account) -> Self {
        Self {
            name: &account.key,
            role: "account",
        }
    }

    pub fn administrator(account: &'a Account) -> Self {
        Self {
            name: &account.key,
            role: "administrator",
        }
    }
}

pub async fn audit(
    db: &mut sqlx::PgConnection,
    by: Actor<'_>,
    action: &str,
    subject: Option<&[u8]>,
    detail: Value,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO account_audit (actor, role, action, subject, detail) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(by.name)
    .bind(by.role)
    .bind(action)
    .bind(subject)
    .bind(detail)
    .execute(db)
    .await?;
    Ok(())
}

// -- getAccount -------------------------------------------------------------------

/// Everything that a client shows about an account.
pub async fn info(state: &AppState, account: &Account) -> Result<wire::AccountInfo> {
    let mut db = state.db.acquire().await?;
    let row = row(&mut db, &account.key, false).await?;
    let vaults = vaults_of(&mut db, &account.key).await?;
    let administrator = crate::console::is_administrator(state, &mut db, &account.key).await?;
    let used = vaults.iter().map(|v| v.stored_bytes).sum();
    let quota = state.hosted.as_ref().map(|h| {
        let own = row.as_ref().and_then(|r| r.quota);
        own.map_or(h.quota_bytes, |q| q.max(0) as u64)
    });
    Ok(wire::AccountInfo {
        hosted: state.hosted.is_some(),
        state: state_of(row.as_ref()).into(),
        administrator,
        storage_offered: state
            .hosted
            .as_ref()
            .is_some_and(|h| h.storage_key.is_some()),
        used_bytes: used,
        quota_bytes: quota.filter(|_| row.is_some()),
        closing: row.and_then(|r| r.closing),
        storage: crate::customer::shown(&mut db, &account.key).await?,
        vaults,
    })
}

async fn vaults_of(
    db: &mut sqlx::PgConnection,
    account: &str,
) -> std::result::Result<Vec<wire::AccountVault>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT v.vault_id, v.shared, coalesce(u.stored_bytes, 0) AS stored, \
           (SELECT coalesce(max(number), 0) FROM revisions r \
             WHERE r.vault_id = v.vault_id AND r.state = 'visible') AS head, \
           (SELECT count(*) FROM vault_members m \
             WHERE m.vault_id = v.vault_id AND m.state = 'active') AS people, \
           c.target_id, c.confirmed_number, extract(epoch FROM c.confirmed_at)::bigint AS at, \
           coalesce(c.own, false) AS own \
         FROM vaults v LEFT JOIN vault_usage u ON u.vault_id = v.vault_id \
         LEFT JOIN LATERAL (SELECT p.target_id, p.confirmed_number, p.confirmed_at, \
             t.target_id IS NOT NULL AS own FROM replica_progress p \
             LEFT JOIN customer_targets t ON t.target_id = p.target_id AND t.account = v.account \
             WHERE p.vault_id = v.vault_id AND p.confirmed_number IS NOT NULL \
             ORDER BY own DESC, p.confirmed_number DESC LIMIT 1) c ON true \
         WHERE v.account = $1 ORDER BY v.shared, v.vault_id",
    )
    .bind(account)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .map(|r| wire::AccountVault {
            vault_id: hex::encode(r.get::<Vec<u8>, _>("vault_id")),
            shared: r.get("shared"),
            stored_bytes: r.get::<i64, _>("stored").max(0) as u64,
            head: r.get::<i64, _>("head") as u64,
            people: r.get::<i64, _>("people") as u64,
            independent: r.get::<Option<i64>, _>("confirmed_number").map(|n| {
                wire::IndependentCopy {
                    target_id: r.get("target_id"),
                    own: r.get("own"),
                    number: n as u64,
                    at: r.get::<Option<i64>, _>("at").unwrap_or(0) as u64,
                }
            }),
        })
        .collect())
}

pub async fn get_account(
    State(state): State<SharedState>,
    headers: HeaderMap,
) -> Result<Json<wire::AccountInfo>> {
    let account = state.oidc.account(&headers).await?;
    Ok(Json(info(&state, &account).await?))
}

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    // The text of the error can repeat the body, which can hold a credential.
    serde_json::from_slice(body).map_err(|_| Problem::bad_request("the body does not parse"))
}

// -- invitations ----------------------------------------------------------------------

/// Keeps the digest of the secret of an invitation. A repeat with the same
/// digest gives the same invitation.
pub async fn invite(
    state: &AppState,
    by: Actor<'_>,
    req: &wire::InviteAccount,
) -> Result<wire::AccountInvited> {
    let hosted = hosted(state)?;
    let digest = Digest::parse_hex(&req.secret_digest)
        .map_err(|_| Problem::bad_request("the digest of the secret does not parse"))?;
    let quota = quota(req.quota_bytes)?;
    let mut tx = state.db.begin().await?;
    let new: Option<(Vec<u8>, i64)> = sqlx::query_as(
        "INSERT INTO account_invitations (invitation_id, secret_digest, quota_bytes, state, \
         expires_at) VALUES ($1, $2, $3, 'invited', now() + make_interval(days => $4)) \
         ON CONFLICT DO NOTHING RETURNING invitation_id, extract(epoch FROM expires_at)::bigint",
    )
    .bind(Id::random().0.as_slice())
    .bind(digest.0.as_slice())
    .bind(quota)
    .bind(hosted.invitation_days)
    .fetch_optional(&mut *tx)
    .await?;
    let (id, expires) = match new {
        Some((id, at)) => {
            audit(
                &mut tx,
                by,
                "invite",
                Some(&id),
                json!({ "quotaBytes": quota }),
            )
            .await?;
            (id, at)
        }
        None => {
            sqlx::query_as(
                "SELECT invitation_id, extract(epoch FROM expires_at)::bigint \
                 FROM account_invitations WHERE secret_digest = $1",
            )
            .bind(digest.0.as_slice())
            .fetch_one(&mut *tx)
            .await?
        }
    };
    tx.commit().await?;
    Ok(wire::AccountInvited {
        invitation_id: hex::encode(id),
        expires_at: expires as u64,
    })
}

fn quota(bytes: Option<u64>) -> Result<Option<i64>> {
    bytes
        .map(|b| i64::try_from(b).map_err(|_| Problem::bad_request("the quota is too large")))
        .transpose()
}

pub async fn withdraw(state: &AppState, by: Actor<'_>, invitation: Id) -> Result<()> {
    let mut tx = state.db.begin().await?;
    let gone = sqlx::query(
        "UPDATE account_invitations SET state = 'withdrawn' \
         WHERE invitation_id = $1 AND state = 'invited'",
    )
    .bind(invitation.0.as_slice())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if gone == 0 {
        return Err(Problem::not_found());
    }
    audit(&mut tx, by, "withdraw", Some(&invitation.0), json!({})).await?;
    tx.commit().await?;
    Ok(())
}

/// Gives the account of the session storage of its own. Every code that does
/// not work gets the same refusal.
pub async fn accept(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::AccountInfo>> {
    let account = state.oidc.account(&headers).await?;
    hosted(&state)?;
    let req: wire::AcceptAccount = parse(&body)?;
    let secret = hex::decode(&req.secret)
        .ok()
        .filter(|s| s.len() == 32)
        .ok_or_else(Problem::not_found)?;
    let mut tx = state.db.begin().await?;
    let found = sqlx::query(
        "SELECT invitation_id, quota_bytes, state, account_id, expires_at > now() AS works \
         FROM account_invitations WHERE secret_digest = $1 FOR UPDATE",
    )
    .bind(Digest::of(&secret).0.as_slice())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(Problem::not_found)?;
    let there = row(&mut tx, &account.key, true).await?;
    let used: String = found.get("state");
    if used == "used"
        && there.as_ref().map(|r| &r.id) == found.get::<Option<Vec<u8>>, _>("account_id").as_ref()
    {
        drop(tx); // A repeat after a lost answer.
        return Ok(Json(info(&state, &account).await?));
    }
    if used != "invited" || !found.get::<bool, _>("works") {
        return Err(Problem::not_found());
    }
    if there.is_some() {
        return Err(Problem::conflict(
            "alreadyAccount",
            "this account has storage here already; the invitation is still unused",
        ));
    }
    // A closed account begins empty, under a new identifier.
    let id = Id::random();
    sqlx::query(
        "INSERT INTO accounts (account, account_id, quota_bytes) VALUES ($1, $2, $3) \
         ON CONFLICT (account) DO UPDATE SET account_id = excluded.account_id, created_at = now(), \
           quota_bytes = excluded.quota_bytes, suspended_at = NULL, closing_since = NULL, \
           close_after = NULL, closing_by = NULL, closed_at = NULL",
    )
    .bind(&account.key)
    .bind(id.0.as_slice())
    .bind(found.get::<Option<i64>, _>("quota_bytes"))
    .execute(&mut *tx)
    .await?;
    let invitation: Vec<u8> = found.get("invitation_id");
    sqlx::query(
        "UPDATE account_invitations SET state = 'used', account_id = $2 WHERE invitation_id = $1",
    )
    .bind(&invitation)
    .bind(id.0.as_slice())
    .execute(&mut *tx)
    .await?;
    audit(
        &mut tx,
        Actor::itself(&account),
        "accept",
        Some(&id.0),
        json!({ "invitation": hex::encode(&invitation) }),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(info(&state, &account).await?))
}

// -- suspension, closure and quota ------------------------------------------------------

/// The account with this identifier, held until the end of the transaction.
async fn by_id(tx: &mut Tx<'_>, id: Id) -> Result<(String, Standing)> {
    let key: String = sqlx::query_scalar(
        "SELECT account FROM accounts WHERE account_id = $1 AND closed_at IS NULL",
    )
    .bind(id.0.as_slice())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(Problem::not_found)?;
    let row = row(tx, &key, true).await?.ok_or_else(Problem::not_found)?;
    Ok((key, row))
}

/// One change of an account by an administrator or a command on the server.
pub async fn change(
    state: &AppState,
    by: Actor<'_>,
    id: Id,
    action: &str,
    req: &wire::ChangeAccount,
) -> Result<()> {
    let hosted = hosted(state)?;
    let mut tx = state.db.begin().await?;
    let (key, now) = by_id(&mut tx, id).await?;
    let mut detail = json!({});
    match action {
        "suspend" | "resume" => {
            let on = action == "suspend";
            if on == now.suspended {
                return Ok(());
            }
            sqlx::query(
                "UPDATE accounts SET suspended_at = CASE WHEN $2 THEN now() END WHERE account = $1",
            )
            .bind(&key)
            .bind(on)
            .execute(&mut *tx)
            .await?;
        }
        "quota" => {
            let bytes = quota(req.quota_bytes)?;
            detail = json!({ "quotaBytes": bytes, "before": now.quota });
            sqlx::query("UPDATE accounts SET quota_bytes = $2 WHERE account = $1")
                .bind(&key)
                .bind(bytes)
                .execute(&mut *tx)
                .await?;
        }
        "close" => {
            if now.closing.is_some() {
                return Ok(());
            }
            same_vaults(&mut tx, &key, &req.vaults).await?;
            close(&mut tx, &key, hosted.closure_days, "administrator").await?;
        }
        "reopen" => {
            if now.closing.is_none() {
                return Ok(());
            }
            reopen(&mut tx, &key).await?;
        }
        _ => return Err(Problem::not_found()),
    }
    audit(&mut tx, by, action, Some(&id.0), detail).await?;
    tx.commit().await?;
    Ok(())
}

/// A closure names what is lost, so that nobody closes more than they saw.
async fn same_vaults(tx: &mut Tx<'_>, account: &str, named: &[String]) -> Result<()> {
    let now: Vec<Vec<u8>> = sqlx::query_scalar("SELECT vault_id FROM vaults WHERE account = $1")
        .bind(account)
        .fetch_all(&mut **tx)
        .await?;
    let now: BTreeSet<String> = now.iter().map(hex::encode).collect();
    if now != named.iter().cloned().collect() {
        return Err(Problem::conflict(
            "vaultsChanged",
            "the account has other vaults than the request names; look at them again",
        )
        .with(json!({ "vaults": now })));
    }
    Ok(())
}

async fn close(tx: &mut Tx<'_>, account: &str, days: i32, by: &str) -> Result<()> {
    sqlx::query(
        "UPDATE accounts SET closing_since = now(), closing_by = $3, \
         close_after = now() + make_interval(days => $2) WHERE account = $1",
    )
    .bind(account)
    .bind(days)
    .bind(by)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn reopen(tx: &mut Tx<'_>, account: &str) -> Result<()> {
    sqlx::query(
        "UPDATE accounts SET closing_since = NULL, close_after = NULL, closing_by = NULL \
         WHERE account = $1",
    )
    .bind(account)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn close_own(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::AccountInfo>> {
    let account = state.oidc.account(&headers).await?;
    let hosted = hosted(&state)?;
    let req: wire::CloseAccount = parse(&body)?;
    let mut tx = state.db.begin().await?;
    let row = row(&mut tx, &account.key, true).await?.ok_or_else(denied)?;
    if row.closing.is_none() {
        same_vaults(&mut tx, &account.key, &req.vaults).await?;
        close(&mut tx, &account.key, hosted.closure_days, "account").await?;
        let by = Actor::itself(&account);
        audit(&mut tx, by, "close", Some(&row.id), json!({})).await?;
        tx.commit().await?;
    }
    Ok(Json(info(&state, &account).await?))
}

pub async fn reopen_own(
    State(state): State<SharedState>,
    headers: HeaderMap,
) -> Result<Json<wire::AccountInfo>> {
    let account = state.oidc.account(&headers).await?;
    hosted(&state)?;
    let mut tx = state.db.begin().await?;
    let row = row(&mut tx, &account.key, true).await?.ok_or_else(denied)?;
    if let Some(c) = &row.closing {
        if c.by != "account" {
            return Err(Problem::new(
                StatusCode::FORBIDDEN,
                "administratorClosed",
                "an administrator asked for this closure and can take it back",
            ));
        }
        reopen(&mut tx, &account.key).await?;
        let by = Actor::itself(&account);
        audit(&mut tx, by, "reopen", Some(&row.id), json!({})).await?;
        tx.commit().await?;
    }
    Ok(Json(info(&state, &account).await?))
}

// -- the end of a closure -------------------------------------------------------------------

/// The keys of everything that the operator stores of some vaults.
const KEYS: &str = "\
 INSERT INTO closure_keys (key, vault_id, account_id) \
 SELECT DISTINCT ON (key) key, vault_id, $4 FROM ( \
   SELECT key, vault_id FROM replicas WHERE vault_id = ANY($1) \
   UNION ALL SELECT $2 || encode(s.vault_id, 'hex') || '/' || encode(a.object_id, 'hex'), s.vault_id \
     FROM segment_attempts a JOIN upload_sessions s USING (session_id) WHERE s.vault_id = ANY($1) \
   UNION ALL SELECT $2 || encode(s.vault_id, 'hex') || '/' || encode(c.object_id, 'hex'), s.vault_id \
     FROM receipts c JOIN upload_sessions s USING (session_id) WHERE s.vault_id = ANY($1) \
   UNION ALL SELECT record_key, vault_id FROM manifests WHERE vault_id = ANY($1) \
   UNION ALL SELECT record_key, vault_id FROM revisions WHERE vault_id = ANY($1) \
   UNION ALL SELECT record_key, vault_id FROM abandoned_revisions WHERE vault_id = ANY($1) \
   UNION ALL SELECT record_key, vault_id FROM fork_revisions WHERE vault_id = ANY($1) \
   UNION ALL SELECT record_key, vault_id FROM extra_records WHERE vault_id = ANY($1) \
   UNION ALL SELECT record_key, vault_id FROM sidecars WHERE vault_id = ANY($1) \
   UNION ALL SELECT * FROM unnest($3::text[], $1::bytea[]) b (key, vault_id)) k \
 ON CONFLICT (key) DO UPDATE SET gone_at = NULL";

/// The rows of a vault, those first that refer to others. Every table with a
/// vault has its line here, or a reason in the test that looks for it.
const FORGET: &[&str] = &[
    "DELETE FROM fetches WHERE vault_id = ANY($1)",
    "DELETE FROM export_jobs WHERE vault_id = ANY($1)",
    "DELETE FROM pending_previews WHERE vault_id = ANY($1)",
    "DELETE FROM upload_places WHERE session_id IN (SELECT session_id FROM upload_sessions \
       WHERE vault_id = ANY($1))",
    "DELETE FROM manifests WHERE vault_id = ANY($1)",
    "DELETE FROM segment_attempts WHERE session_id IN (SELECT session_id FROM upload_sessions \
       WHERE vault_id = ANY($1))",
    "DELETE FROM receipts WHERE session_id IN (SELECT session_id FROM upload_sessions \
       WHERE vault_id = ANY($1))",
    "DELETE FROM upload_sessions WHERE vault_id = ANY($1)",
    "DELETE FROM reservations WHERE vault_id = ANY($1)",
    "DELETE FROM revisions WHERE vault_id = ANY($1)",
    "DELETE FROM abandoned_revisions WHERE vault_id = ANY($1)",
    "DELETE FROM fork_revisions WHERE vault_id = ANY($1)",
    "DELETE FROM extra_records WHERE vault_id = ANY($1)",
    "DELETE FROM deletion_plans WHERE vault_id = ANY($1)",
    "DELETE FROM jobs WHERE vault_id = ANY($1)",
    "DELETE FROM sidecars WHERE vault_id = ANY($1)",
    "DELETE FROM device_envelopes WHERE vault_id = ANY($1)",
    "DELETE FROM devices_seen WHERE vault_id = ANY($1)",
    "DELETE FROM worker_notes WHERE vault_id = ANY($1)",
    "DELETE FROM pairings WHERE vault_id = ANY($1)",
    "DELETE FROM vault_members WHERE vault_id = ANY($1)",
    "DELETE FROM missing_objects WHERE vault_id = ANY($1)",
    "DELETE FROM unexplained_objects WHERE vault_id = ANY($1)",
    "DELETE FROM vault_holds WHERE vault_id = ANY($1)",
    "DELETE FROM replica_progress WHERE vault_id = ANY($1)",
    "DELETE FROM replicas WHERE vault_id = ANY($1)",
    "DELETE FROM vault_usage WHERE vault_id = ANY($1)",
    "DELETE FROM vaults WHERE vault_id = ANY($1)",
];

/// Gives up the vaults of the accounts whose waiting time is over.
pub async fn finish_closures(state: &AppState) -> Res<usize> {
    if state.hosted.is_none() {
        // Nobody could take a closure back now. Its waiting time begins again
        // when the deployment takes several accounts again.
        sqlx::query(
            "UPDATE accounts SET close_after = now() + (close_after - closing_since), \
             closing_since = now() WHERE closing_since IS NOT NULL",
        )
        .execute(&state.db)
        .await
        .map_err(e)?;
        return Ok(0);
    }
    let due: Vec<String> = sqlx::query_scalar(
        "SELECT account FROM accounts WHERE close_after <= now() AND closed_at IS NULL",
    )
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    let mut done = 0;
    for account in due {
        done += usize::from(finish_one(state, &account).await?);
    }
    Ok(done)
}

async fn owned(db: &mut sqlx::PgConnection, account: &str) -> Res<Vec<Vec<u8>>> {
    sqlx::query_scalar("SELECT vault_id FROM vaults WHERE account = $1 ORDER BY vault_id")
        .bind(account)
        .fetch_all(db)
        .await
        .map_err(e)
}

async fn finish_one(state: &AppState, account: &str) -> Res<bool> {
    let mut db = state.db.acquire().await.map_err(e)?;
    let vaults = owned(&mut db, account).await?;
    drop(db);
    let ids = vaults
        .iter()
        .map(|v| Id::from_slice(v).map_err(|x| x.message))
        .collect::<Res<Vec<Id>>>()?;
    // No commit of these vaults runs meanwhile. The order is always the same.
    let mut slots = Vec::new();
    for id in &ids {
        slots.push(state.vaults.slot(*id).lock_owned().await);
    }
    let mut tx = state.db.begin().await.map_err(e)?;
    // The last look: still closing, still over, still the same vaults. A vault
    // that came or went is for the next round.
    let due: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT account_id FROM accounts WHERE account = $1 AND close_after <= now() \
         AND closed_at IS NULL FOR UPDATE",
    )
    .bind(account)
    .fetch_optional(&mut *tx)
    .await
    .map_err(e)?;
    let Some(id) = due else { return Ok(false) };
    if owned(&mut tx, account).await? != vaults {
        return Ok(false);
    }
    let bootstraps: Vec<String> = ids.iter().map(layout::bootstrap_key).collect();
    sqlx::query(KEYS)
        .bind(&vaults)
        .bind(layout::OBJECTS_PREFIX)
        .bind(&bootstraps)
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(e)?;
    for sql in FORGET {
        sqlx::query(*sql)
            .bind(&vaults)
            .execute(&mut *tx)
            .await
            .map_err(|x| format!("{sql}: {x}"))?;
    }
    for sql in [
        "DELETE FROM customer_targets WHERE account = $1",
        "DELETE FROM web_sessions WHERE account = $1",
        "UPDATE accounts SET closed_at = now(), closing_since = NULL, close_after = NULL, \
           closing_by = NULL, suspended_at = NULL WHERE account = $1",
    ] {
        sqlx::query(sql)
            .bind(account)
            .execute(&mut *tx)
            .await
            .map_err(e)?;
    }
    let detail = json!({ "vaults": vaults.iter().map(hex::encode).collect::<Vec<_>>() });
    audit(&mut tx, Actor::SERVICE, "closed", Some(&id), detail)
        .await
        .map_err(e)?;
    fault::point("before-closure");
    for slot in &mut slots {
        **slot = None;
    }
    tx.commit().await.map_err(e)?;
    tracing::info!("the account {} is closed", hex::encode(&id));
    Ok(true)
}

/// How long after the first deletion the service looks again for a copy that
/// was on its way.
const LOOK_AGAIN_SECONDS: f64 = 3600.0;

/// Deletes what closed accounts left at every storage of the operator. What a
/// target does not delete now is tried again in the next round.
pub async fn delete_closed(state: &AppState) -> Res<usize> {
    let keys: Vec<(String, Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT key, vault_id, account_id FROM closure_keys k WHERE (gone_at IS NULL \
           OR gone_at < now() - make_interval(secs => $1)) \
         AND NOT EXISTS (SELECT 1 FROM vaults v WHERE v.vault_id = k.vault_id) ORDER BY random()",
    )
    .bind(LOOK_AGAIN_SECONDS)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    let mut failed = vec![0; state.targets.len()];
    let mut problem = None;
    let mut gone = 0;
    for (key, vault, account) in keys {
        state.round("staging");
        let mut everywhere = true;
        for (t, failed) in state.targets.iter().zip(&mut failed) {
            if *failed >= 3 {
                everywhere = false;
                continue;
            }
            let result = match t.stat(&key).await {
                Ok(Some(_)) => t.delete_exact_replica(&key, None).await.map(|()| true),
                Ok(None) => Ok(false),
                Err(x) => Err(x),
            };
            let said = match result {
                Ok(true) => "deleted".to_string(),
                Ok(false) => continue,
                Err(x) => {
                    *failed += 1;
                    everywhere = false;
                    problem.get_or_insert(format!("target {}: {x}", t.target_id()));
                    format!("failed: {x}")
                }
            };
            sqlx::query(
                "INSERT INTO deletion_log (plan_id, vault_id, target_id, key, result) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(&account)
            .bind(&vault)
            .bind(t.target_id())
            .bind(&key)
            .bind(said)
            .execute(&state.db)
            .await
            .map_err(e)?;
        }
        if !everywhere {
            continue;
        }
        gone += 1;
        // A copier that was on its way can have listed its copy again.
        sqlx::query("DELETE FROM replicas WHERE key = $1")
            .bind(&key)
            .execute(&state.db)
            .await
            .map_err(e)?;
        sqlx::query(
            "WITH second AS (DELETE FROM closure_keys WHERE key = $1 AND gone_at IS NOT NULL) \
             UPDATE closure_keys SET gone_at = now() WHERE key = $1 AND gone_at IS NULL",
        )
        .bind(&key)
        .execute(&state.db)
        .await
        .map_err(e)?;
    }
    problem.map_or(Ok(gone), Err)
}

// -- the commands on the server -----------------------------------------------------------------

/// What whoever has the server does beside the running service.
pub mod command {
    use drive_archive::{Digest, Id};
    use drive_protocol::account::{ChangeAccount, InviteAccount, ACCOUNT_CODE};
    use sqlx::Row;

    use super::Actor;
    use crate::config::Config;

    type Res<T> = Result<T, String>;

    pub async fn add_administrator(config: &Config, subject: &str) -> Res<()> {
        crate::console::add(&*crate::open(config).await?, subject).await
    }

    pub async fn remove_administrator(config: &Config, subject: &str, last: bool) -> Res<()> {
        crate::console::remove(&*crate::open(config).await?, subject, last).await
    }

    pub async fn invite(config: &Config, quota_bytes: Option<u64>) -> Res<String> {
        let state = crate::open(config).await?;
        let mut secret = [0u8; 32];
        getrandom::getrandom(&mut secret).map_err(|e| e.to_string())?;
        let req = InviteAccount {
            secret_digest: Digest::of(&secret).hex(),
            quota_bytes,
        };
        super::invite(&state, Actor::COMMAND, &req)
            .await
            .map_err(|p| p.message)?;
        Ok(format!(
            "{ACCOUNT_CODE}{}\nGive this code to the person, not over the service. It works once.",
            hex::encode(secret)
        ))
    }

    pub async fn list(config: &Config) -> Res<String> {
        let state = crate::open(config).await?;
        super::begin(&state).await?;
        let rows = sqlx::query(
            "SELECT a.account, encode(a.account_id, 'hex') AS id, \
               CASE WHEN a.closing_since IS NOT NULL THEN 'closing' \
                 WHEN a.suspended_at IS NOT NULL THEN 'suspended' ELSE 'active' END AS state, \
               ARRAY(SELECT encode(vault_id, 'hex') FROM vaults v WHERE v.account = a.account \
                 ORDER BY 1) AS vaults \
             FROM accounts a WHERE closed_at IS NULL ORDER BY created_at",
        )
        .fetch_all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
        let mut out = vec!["identifier  state  subject  vaults".to_string()];
        for r in rows {
            let key: String = r.get("account");
            let subject = key.split_once('|').map_or("", |(_, s)| s);
            let vaults: Vec<String> = r.get("vaults");
            out.push(format!(
                "{}  {}  {subject}  {}",
                r.get::<String, _>("id"),
                r.get::<String, _>("state"),
                vaults.join(" ")
            ));
        }
        Ok(out.join("\n"))
    }

    pub async fn change(
        config: &Config,
        account: &str,
        action: &str,
        vaults: Vec<String>,
    ) -> Res<String> {
        let state = crate::open(config).await?;
        let id = Id::parse_hex(account)
            .map_err(|_| "name the account by its identifier, as `accounts` lists it")?;
        let req = ChangeAccount {
            vaults,
            ..Default::default()
        };
        super::change(&state, Actor::COMMAND, id, action, &req)
            .await
            .map_err(|p| match p.code {
                "vaultsChanged" => {
                    "name each vault that is lost with --vault; `accounts` lists them".to_string()
                }
                "notFound" => "no account has this identifier".to_string(),
                _ => p.message,
            })?;
        Ok(match action {
            "suspend" => "the account is suspended; it reads and exports, and stores nothing new",
            "resume" => "the account is active again",
            "close" => {
                "the account waits for its closure; `reopen-account` takes it back until then"
            }
            _ => "the closure is taken back",
        }
        .into())
    }
}
