//! The console of the operator, for accounts with the administrator role.
//! The role comes from the configuration or a command on the server. It gives
//! no capability in a vault and no reading of a record or an object: what is
//! shown here are states, sizes, times and opaque identifiers. The role is
//! looked up for each request.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use drive_protocol::account as wire;
use serde_json::{json, Value};

use crate::accounts::{self, audit, Actor};
use crate::auth::{account_key, Account};
use crate::problem::{Problem, Result};
use crate::{parse_id, AppState, SharedState};

/// The role of an account, from the configuration of this process or from the
/// database as it is now.
pub async fn is_administrator(
    state: &AppState,
    db: &mut sqlx::PgConnection,
    account: &str,
) -> std::result::Result<bool, sqlx::Error> {
    let Some(hosted) = &state.hosted else {
        return Ok(false);
    };
    if hosted.administrators.contains(account) {
        return Ok(true);
    }
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM administrators WHERE account = $1)")
        .bind(account)
        .fetch_one(db)
        .await
}

/// The account of a request of the console. A request without a session gets
/// the refusal of every operation; one without the role learns only that.
async fn administrator(state: &AppState, headers: &HeaderMap) -> Result<Account> {
    let account = state.oidc.account(headers).await?;
    let mut db = state.db.acquire().await?;
    if is_administrator(state, &mut db, &account.key).await? {
        return Ok(account);
    }
    Err(Problem::new(
        StatusCode::FORBIDDEN,
        "administratorRequired",
        "this account does not have the administrator role",
    ))
}

fn private(answer: impl IntoResponse) -> Response {
    let mut r = answer.into_response();
    let value = HeaderValue::from_static("no-store");
    r.headers_mut().insert(header::CACHE_CONTROL, value);
    r
}

// -- the sections ---------------------------------------------------------------

/// The rows of a query as a JSON list. The columns carry the names of the wire.
async fn rows(state: &AppState, sql: &'static str) -> Result<Value> {
    let whole = format!("SELECT coalesce(jsonb_agg(to_jsonb(x)), '[]'::jsonb) FROM ({sql}) x");
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(whole))
        .fetch_one(&state.db)
        .await?)
}

const ACCOUNTS: &str = r#"
SELECT encode(a.account_id, 'hex') AS "accountId",
    substr(a.account, strpos(a.account, '|') + 1) AS subject,
    CASE WHEN a.closing_since IS NOT NULL THEN 'closing'
         WHEN a.suspended_at IS NOT NULL THEN 'suspended' ELSE 'active' END AS state,
    a.suspended_at IS NOT NULL AS suspended,
    extract(epoch FROM a.close_after)::bigint AS "closeAfter", a.closing_by AS "closingBy",
    extract(epoch FROM a.created_at)::bigint AS "createdAt",
    a.quota_bytes AS "ownQuotaBytes",
    coalesce((SELECT sum(u.stored_bytes) FROM vaults v JOIN vault_usage u USING (vault_id)
        WHERE v.account = a.account), 0)::bigint AS "usedBytes",
    ARRAY(SELECT encode(v.vault_id, 'hex') FROM vaults v WHERE v.account = a.account
        ORDER BY 1) AS vaults,
    (SELECT count(*) FROM vault_members m JOIN vaults v USING (vault_id)
        WHERE v.account = a.account AND m.state = 'active') AS people
FROM accounts a WHERE a.closed_at IS NULL ORDER BY a.created_at, a.account_id"#;

const INVITATIONS: &str = r#"
SELECT encode(invitation_id, 'hex') AS "invitationId", quota_bytes AS "quotaBytes",
    extract(epoch FROM created_at)::bigint AS "createdAt",
    extract(epoch FROM expires_at)::bigint AS "expiresAt"
FROM account_invitations WHERE state = 'invited' AND expires_at > now() ORDER BY created_at"#;

const ADMINISTRATORS: &str = r#"
SELECT substr(account, strpos(account, '|') + 1) AS subject, 'command' AS "from"
FROM administrators ORDER BY since"#;

/// The storages of customers: whose, how far and whether they answer. Never
/// where.
const CUSTOMERS: &str = r#"
SELECT encode(a.account_id, 'hex') AS "accountId", t.kind, t.whole,
    extract(epoch FROM t.answered_at)::bigint AS "answeredAt",
    extract(epoch FROM t.failing_since)::bigint AS "failingSince", t.error AS problem,
    (SELECT coalesce(sum(greatest(0, h.head - coalesce(p.covered, 0))), 0) FROM vaults v
        CROSS JOIN LATERAL (SELECT coalesce(max(number), 0) AS head FROM revisions r
            WHERE r.vault_id = v.vault_id AND r.state = 'visible') h
        LEFT JOIN replica_progress p ON p.vault_id = v.vault_id AND p.target_id = t.target_id
        WHERE v.account = t.account)::bigint AS lag,
    (SELECT coalesce(sum(c.length), 0) FROM vaults v
        JOIN manifests m ON m.vault_id = v.vault_id AND m.visible
        JOIN receipts c ON c.session_id = m.session_id AND c.deleted_at IS NULL
        WHERE v.account = t.account AND NOT EXISTS (SELECT 1 FROM replicas x
            WHERE x.target_id = t.target_id AND x.key = 'archive/objects/'
                || encode(v.vault_id, 'hex') || '/' || encode(c.object_id, 'hex')))::bigint
        AS "pendingBytes"
FROM customer_targets t JOIN accounts a USING (account) ORDER BY 1"#;

const REPLICAS: &str = r#"
SELECT p.target_id AS "targetId", count(*) AS vaults,
    sum(greatest(0, h.head - p.covered))::bigint AS lag,
    count(*) FILTER (WHERE p.last_error IS NOT NULL OR p.extra_error IS NOT NULL) AS failing
FROM replica_progress p
CROSS JOIN LATERAL (SELECT coalesce(max(number), 0) AS head FROM revisions r
    WHERE r.vault_id = p.vault_id AND r.state = 'visible') h
WHERE p.target_id NOT LIKE 'customer-%' GROUP BY 1 ORDER BY 1"#;

const JOBS: &str = r#"
SELECT encode(job_id, 'hex') AS "jobId", encode(vault_id, 'hex') AS "vaultId", state,
    attempts, encode(lease_holder, 'hex') AS "leaseHolder",
    extract(epoch FROM lease_until)::bigint AS "leaseUntil",
    extract(epoch FROM created_at)::bigint AS "createdAt"
FROM jobs WHERE state <> 'done' ORDER BY state = 'leased' DESC, created_at LIMIT 200"#;

const QUEUES: &str = r#"
SELECT encode(vault_id, 'hex') AS "vaultId",
    count(*) FILTER (WHERE state = 'open') AS open,
    count(*) FILTER (WHERE state = 'leased') AS leased,
    count(*) FILTER (WHERE state = 'done') AS done,
    count(*) FILTER (WHERE state = 'failed') AS failed
FROM jobs GROUP BY 1 ORDER BY 1"#;

const WORKERS: &str = r#"
SELECT encode(vault_id, 'hex') AS "vaultId", encode(device_id, 'hex') AS "deviceId",
    extract(epoch FROM stored_at)::bigint AS "reportedAt"
FROM worker_notes WHERE kind = 'report' ORDER BY 1, 2"#;

const RECOVERY: &str = r#"
SELECT encode(v.vault_id, 'hex') AS "vaultId",
    (SELECT coalesce(max(number), 0) FROM revisions r
        WHERE r.vault_id = v.vault_id AND r.state = 'visible') AS head,
    (SELECT count(*) FROM revisions r
        WHERE r.vault_id = v.vault_id AND r.state <> 'visible') AS pending,
    (SELECT max(attempts) FROM export_jobs j WHERE j.vault_id = v.vault_id) AS attempts,
    c.confirmed_number AS "confirmedNumber", c.own AS "ownStorage",
    CASE WHEN c.own THEN NULL ELSE c.target_id END AS "targetId",
    extract(epoch FROM c.confirmed_at)::bigint AS "confirmedAt",
    (SELECT kind FROM vault_holds h WHERE h.vault_id = v.vault_id) AS hold
FROM vaults v LEFT JOIN LATERAL (SELECT p.*, p.target_id LIKE 'customer-%' AS own
    FROM replica_progress p WHERE p.vault_id = v.vault_id AND p.confirmed_number IS NOT NULL
    ORDER BY p.confirmed_number DESC LIMIT 1) c ON true ORDER BY 1"#;

const PLANS: &str = r#"
SELECT encode(plan_id, 'hex') AS "planId", encode(vault_id, 'hex') AS "vaultId", state,
    number, deleted, extract(epoch FROM execute_after)::bigint AS "executeAfter",
    extract(epoch FROM finished_at)::bigint AS "finishedAt",
    jsonb_array_length(coalesce(report->'delete', '[]'::jsonb)) AS objects,
    report->>'stale' AS stale, report->>'waiting' AS waiting
FROM deletion_plans ORDER BY created_at DESC LIMIT 200"#;

const HOLDS: &str = r#"
SELECT encode(vault_id, 'hex') AS "vaultId", kind, extract(epoch FROM since)::bigint AS since
FROM vault_holds ORDER BY since"#;

const LEFT: &str = r#"
SELECT encode(account_id, 'hex') AS "accountId",
    count(*) FILTER (WHERE gone_at IS NULL) AS waiting,
    count(*) FILTER (WHERE gone_at IS NOT NULL) AS deleted
FROM closure_keys GROUP BY 1 ORDER BY 1"#;

/// Transfers that did not end well in the last month.
const TRANSFERS: &str = r#"
SELECT encode(session_id, 'hex') AS "sessionId", encode(operation_id, 'hex') AS "operationId",
    encode(vault_id, 'hex') AS "vaultId", state,
    extract(epoch FROM last_activity)::bigint AS "lastActivity"
FROM upload_sessions WHERE state NOT IN ('open', 'committed')
    AND last_activity > now() - interval '30 days' ORDER BY last_activity DESC LIMIT 200"#;

const AUDIT: &str = r#"
SELECT l.entry, extract(epoch FROM l.at)::bigint AS at, l.role, l.action,
    encode(l.subject, 'hex') AS subject, l.detail,
    CASE WHEN l.role IN ('command', 'service') THEN NULL
         ELSE coalesce(encode(a.account_id, 'hex'), substr(l.actor, strpos(l.actor, '|') + 1)) END
        AS actor
FROM account_audit l LEFT JOIN accounts a ON a.account = l.actor
ORDER BY l.entry DESC LIMIT 500"#;

async fn targets(state: &AppState) -> Result<Value> {
    let mut out = Vec::new();
    for (i, t) in state.targets.iter().enumerate() {
        type Seen = (
            Option<i64>,
            Option<i64>,
            Option<i64>,
            Option<i64>,
            i64,
            i64,
            Option<i64>,
            i64,
            i64,
        );
        let seen: Seen = sqlx::query_as(
            "SELECT extract(epoch FROM h.answered_at)::bigint, \
               extract(epoch FROM h.failing_since)::bigint, h.total_bytes, h.free_bytes, \
               coalesce(g.bytes, 0), coalesce(g.objects, 0), \
               extract(epoch FROM c.finished_at)::bigint, coalesce(c.lost, 0), \
               coalesce(c.unreadable, 0) \
             FROM (SELECT 1) one LEFT JOIN target_health h ON h.target_id = $1 \
             LEFT JOIN target_usage g ON g.target_id = $1 \
             LEFT JOIN target_checks c ON c.target_id = $1",
        )
        .bind(t.target_id())
        .fetch_one(&state.db)
        .await?;
        let report = crate::qualify::report(&state.db, t.as_ref())
            .await
            .map_err(Problem::internal)?;
        let rooms = crate::quotas::shown(state, i)
            .await
            .map_err(Problem::internal)?;
        out.push(json!({
            "targetId": t.target_id(), "kind": t.kind(), "role": crate::replicate::role(state, i),
            "state": state.states[i].name(), "answeredAt": seen.0, "failingSince": seen.1,
            "totalBytes": seen.2, "freeBytes": seen.3, "storedBytes": seen.4, "objects": seen.5,
            "checkedAt": seen.6, "lost": seen.7, "unreadable": seen.8,
            "report": report, "rooms": rooms,
        }));
    }
    Ok(out.into())
}

pub async fn get_section(
    State(state): State<SharedState>,
    Path(section): Path<String>,
    headers: HeaderMap,
) -> Result<Response> {
    administrator(&state, &headers).await?;
    let s: &AppState = &state;
    let body = match section.as_str() {
        "accounts" => {
            let hosted = accounts::hosted(s)?;
            let mut roles: Vec<Value> = hosted
                .administrators
                .iter()
                .map(|a| {
                    let subject = a.split_once('|').map_or("", |(_, s)| s);
                    json!({ "subject": subject, "from": "configuration" })
                })
                .collect();
            if let Value::Array(more) = rows(s, ADMINISTRATORS).await? {
                roles.extend(more);
            }
            json!({
                "accounts": rows(s, ACCOUNTS).await?, "invitations": rows(s, INVITATIONS).await?,
                "administrators": roles, "quotaBytes": hosted.quota_bytes,
                "closureDays": hosted.closure_days, "invitationDays": hosted.invitation_days,
            })
        }
        "storage" => json!({
            "targets": targets(s).await?, "copies": s.copies(), "spread": s.placement.spread,
        }),
        "backups" => {
            let mut db = s.db.acquire().await?;
            let database = crate::health::database_backup(&mut db).await?;
            json!({
                "replicas": rows(s, REPLICAS).await?, "customers": rows(s, CUSTOMERS).await?,
                "database": database,
            })
        }
        "workers" => json!({
            "queues": rows(s, QUEUES).await?, "jobs": rows(s, JOBS).await?,
            "workers": rows(s, WORKERS).await?,
        }),
        "recovery" => json!({ "vaults": rows(s, RECOVERY).await? }),
        "maintenance" => json!({
            "plans": rows(s, PLANS).await?, "holds": rows(s, HOLDS).await?,
            "closures": rows(s, LEFT).await?,
        }),
        "diagnostics" => json!({
            "commit": crate::COMMIT, "versions": drive_protocol::PROTOCOL_VERSIONS,
            "stalled": s.stalled(), "requests": s.requests.shown(),
            "transfers": rows(s, TRANSFERS).await?,
        }),
        "audit" => json!({ "entries": rows(s, AUDIT).await? }),
        _ => return Err(Problem::not_found()),
    };
    Ok(private(Json(body)))
}

// -- changes ------------------------------------------------------------------------

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| Problem::bad_request(format!("the body: {e}")))
}

pub async fn invite(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    let who = administrator(&state, &headers).await?;
    let req: wire::InviteAccount = parse(&body)?;
    let made = accounts::invite(&state, Actor::administrator(&who), &req).await?;
    Ok(private((StatusCode::CREATED, Json(made))))
}

pub async fn withdraw(
    State(state): State<SharedState>,
    Path(invitation): Path<String>,
    headers: HeaderMap,
) -> Result<Response> {
    let who = administrator(&state, &headers).await?;
    let id = parse_id(&invitation)?;
    accounts::withdraw(&state, Actor::administrator(&who), id).await?;
    Ok(private(Json(json!({}))))
}

pub async fn change(
    State(state): State<SharedState>,
    Path((account, action)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    let who = administrator(&state, &headers).await?;
    let id = parse_id(&account)?;
    let req: wire::ChangeAccount = parse(&body)?;
    accounts::change(&state, Actor::administrator(&who), id, &action, &req).await?;
    Ok(private(Json(json!({}))))
}

// -- the role, by a command on the server --------------------------------------------------

/// Gives the role to the account with this subject.
pub async fn add(state: &AppState, subject: &str) -> std::result::Result<(), String> {
    if state.hosted.is_none() {
        return Err("the configuration has no [accounts], so there is no console".into());
    }
    let key = account_key(state.oidc.issuer(), subject);
    let work = async {
        let mut tx = state.db.begin().await?;
        let new =
            sqlx::query("INSERT INTO administrators (account) VALUES ($1) ON CONFLICT DO NOTHING")
                .bind(&key)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        if new == 1 {
            let detail = json!({ "subject": subject });
            audit(&mut tx, Actor::COMMAND, "addAdministrator", None, detail).await?;
        }
        tx.commit().await
    };
    work.await.map_err(|e: sqlx::Error| e.to_string())
}

/// Takes the role away. The last one goes only when that is meant.
pub async fn remove(
    state: &AppState,
    subject: &str,
    also_last: bool,
) -> std::result::Result<(), String> {
    let key = account_key(state.oidc.issuer(), subject);
    let configured = state.hosted.as_ref().map(|h| &h.administrators);
    if configured.is_some_and(|c| c.contains(&key)) {
        return Err(format!(
            "{subject} has the role from [accounts] administrators in the configuration; \
             take it out there and restart the service"
        ));
    }
    let e = |e: sqlx::Error| e.to_string();
    let mut tx = state.db.begin().await.map_err(e)?;
    // Two commands at once must not each leave the other one as the last.
    sqlx::query("LOCK TABLE administrators IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .map_err(e)?;
    let gone = sqlx::query("DELETE FROM administrators WHERE account = $1")
        .bind(&key)
        .execute(&mut *tx)
        .await
        .map_err(e)?
        .rows_affected();
    if gone == 0 {
        return Err(format!("{subject} does not have the role"));
    }
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM administrators")
        .fetch_one(&mut *tx)
        .await
        .map_err(e)?;
    if left == 0 && configured.is_none_or(|c| c.is_empty()) && !also_last {
        return Err(format!(
            "{subject} is the last administrator. Nobody could open the console; add another one \
             first, or say --also-the-last"
        ));
    }
    let detail = json!({ "subject": subject });
    audit(&mut tx, Actor::COMMAND, "removeAdministrator", None, detail)
        .await
        .map_err(e)?;
    tx.commit().await.map_err(e)
}
