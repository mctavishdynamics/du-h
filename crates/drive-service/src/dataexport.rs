//! Everything that the service holds about an account, for that account: the
//! recovery root of each vault that it owns, and its records in one readable
//! file. The account session is enough, without a device: whoever lost every
//! device and still has the kit needs exactly this. What it gives of a vault
//! is ciphertext.

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Json;
use drive_archive::{layout, Digest, Id};
use drive_protocol::account as wire;
use serde_json::{json, Value};
use sqlx::Row;

use crate::auth::Account;
use crate::problem::{Problem, Result};
use crate::replicate::{read_source, Failed, Item};
use crate::transfer::{body_within, share};
use crate::{accounts, parse_id, AppState, SharedState};

/// The files of the recovery root of the vault `$1`, with `$2` before the name
/// of an object and `$3` as the key of the bootstrap: the visible history with
/// what no plan deleted.
const FILES: &str = "\
 SELECT key, digest, length FROM ( \
   SELECT $3 AS key, bootstrap_digest AS digest, length(bootstrap)::bigint AS length \
     FROM vaults WHERE vault_id = $1 \
   UNION ALL SELECT record_key, digest, length(bytes) FROM revisions \
     WHERE vault_id = $1 AND state = 'visible' \
   UNION ALL SELECT record_key, digest, length(bytes) FROM abandoned_revisions WHERE vault_id = $1 \
   UNION ALL SELECT record_key, digest, length(bytes) FROM extra_records WHERE vault_id = $1 \
   UNION ALL SELECT record_key, digest, length(bytes) FROM manifests WHERE vault_id = $1 AND visible \
   UNION ALL SELECT record_key, digest, length FROM sidecars WHERE vault_id = $1 \
   UNION ALL SELECT $2 || encode(c.object_id, 'hex'), c.digest, c.length \
     FROM manifests m JOIN receipts c ON c.session_id = m.session_id \
     WHERE m.vault_id = $1 AND m.visible AND c.deleted_at IS NULL) f \
 WHERE NOT EXISTS (SELECT 1 FROM deletion_log d WHERE d.key = f.key \
   AND d.result IN ('deleted', 'absent'))";

const PAGE: i64 = 5000;

/// The vault, when the account of the session owns it. For every other account
/// it does not exist, also for a member.
async fn own(state: &AppState, headers: &HeaderMap, vault: &str) -> Result<Id> {
    let account = state.oidc.account(headers).await?;
    let vault = parse_id(vault)?;
    let owns: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM vaults WHERE vault_id = $1 AND account = $2)",
    )
    .bind(vault.0.as_slice())
    .bind(&account.key)
    .fetch_one(&state.db)
    .await?;
    if owns {
        Ok(vault)
    } else {
        Err(Problem::not_found())
    }
}

fn prefix(vault: &Id) -> String {
    format!("{}{}/", layout::OBJECTS_PREFIX, vault.hex())
}

pub async fn list(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    Query(q): Query<wire::ExportQuery>,
    headers: HeaderMap,
) -> Result<Json<wire::ExportPage>> {
    let vault = own(&state, &headers, &vault).await?;
    let sql = format!(
        "{FILES} AND ($4::text IS NULL OR f.key COLLATE \"C\" > $4) \
         ORDER BY f.key COLLATE \"C\" LIMIT $5"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(vault.0.as_slice())
        .bind(prefix(&vault))
        .bind(layout::bootstrap_key(&vault))
        .bind(&q.after)
        .bind(PAGE)
        .fetch_all(&state.db)
        .await?;
    let files: Vec<wire::ExportFile> = rows
        .iter()
        .map(|r| wire::ExportFile {
            key: r.get(0),
            digest: hex::encode(r.get::<Vec<u8>, _>(1)),
            length: r.get::<Option<i64>, _>(2).map(|l| l as u64),
        })
        .collect();
    let next = files
        .last()
        .filter(|_| files.len() as i64 == PAGE)
        .map(|f| f.key.clone());
    Ok(Json(wire::ExportPage { files, next }))
}

/// One file, with exactly the bytes that its digest names.
pub async fn read(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    Query(q): Query<wire::FileQuery>,
    headers: HeaderMap,
) -> Result<Response> {
    let vault = own(&state, &headers, &vault).await?;
    let sql = format!("{FILES} AND f.key = $4 LIMIT 1");
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(vault.0.as_slice())
        .bind(prefix(&vault))
        .bind(layout::bootstrap_key(&vault))
        .bind(&q.key)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(Problem::not_found)?;
    let item = Item {
        key: row.get(0),
        digest: Digest::from_slice(&row.get::<Vec<u8>, _>(1))
            .map_err(|e| Problem::internal(e.message))?,
        length: row.get::<Option<i64>, _>(2).map(|l| l as u64),
    };
    let held = share(&state, item.length.unwrap_or(1 << 22)).await?;
    let bytes = read_source(&state, "", &item).await.map_err(|e| match e {
        Failed::Missing(why) => {
            tracing::warn!("a data export: {why}");
            Problem::new(
                axum::http::StatusCode::GONE,
                "fileMissing",
                "no storage of the service has this file any more",
            )
        }
        Failed::Other(why) => {
            tracing::warn!("a data export: {why}");
            Problem::unavailable("targetUnavailable", "the storage does not answer now", 10)
        }
    })?;
    Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::CACHE_CONTROL, "no-store")
        .body(body_within(bytes, held))
        .map_err(|e| Problem::internal(e.to_string()))
}

// -- the records ----------------------------------------------------------------------

/// What the service holds about an account, by the name in the file. Each query
/// takes the account. The names of people and devices are sealed and come so.
const RECORDS: &[(&str, &str)] = &[
    (
        "account",
        r#"SELECT encode(account_id, 'hex') AS "accountId", created_at AS "createdAt",
            quota_bytes AS "quotaBytes", suspended_at AS "suspendedAt",
            closing_since AS "closingSince", close_after AS "closeAfter",
            closing_by AS "closingBy", closed_at AS "closedAt" FROM accounts WHERE account = $1"#,
    ),
    (
        "administrator",
        r#"SELECT since FROM administrators WHERE account = $1"#,
    ),
    (
        "invitations",
        r#"SELECT encode(i.invitation_id, 'hex') AS "invitationId", i.created_at AS "createdAt",
            i.expires_at AS "expiresAt", i.quota_bytes AS "quotaBytes"
            FROM account_invitations i JOIN accounts a USING (account_id) WHERE a.account = $1"#,
    ),
    (
        "vaults",
        r#"SELECT encode(v.vault_id, 'hex') AS "vaultId", v.shared,
            coalesce(u.stored_bytes, 0) AS "storedBytes" FROM vaults v
            LEFT JOIN vault_usage u USING (vault_id) WHERE v.account = $1 ORDER BY 1"#,
    ),
    (
        "revisions",
        r#"SELECT encode(r.vault_id, 'hex') AS "vaultId", r.number,
            encode(r.digest, 'hex') AS digest, encode(r.signer_device, 'hex') AS "signerDevice",
            r.state, r.accepted_at AS "acceptedAt", r.visible_at AS "visibleAt"
            FROM revisions r JOIN vaults v USING (vault_id)
            WHERE v.account = $1 ORDER BY 1, r.number"#,
    ),
    (
        "copies",
        r#"SELECT encode(p.vault_id, 'hex') AS "vaultId", p.target_id AS "targetId", p.covered,
            p.confirmed_number AS "confirmedNumber", p.confirmed_at AS "confirmedAt",
            encode(p.confirmed_device, 'hex') AS "confirmedDevice"
            FROM replica_progress p JOIN vaults v USING (vault_id)
            WHERE v.account = $1 ORDER BY 1, 2"#,
    ),
    (
        "devices",
        r#"SELECT encode(p.vault_id, 'hex') AS "vaultId", encode(p.device_id, 'hex') AS "deviceId",
            p.platform, p.capabilities, p.state, p.decided_at AS "decidedAt",
            encode(p.member_id, 'hex') AS "memberId", s.last_seen AS "lastSeen"
            FROM pairings p JOIN vaults v USING (vault_id)
            LEFT JOIN vault_members m ON m.member_id = p.member_id
            LEFT JOIN devices_seen s ON s.vault_id = p.vault_id AND s.device_id = p.device_id
            WHERE v.account = $1 OR m.account = $1 ORDER BY 1, 2"#,
    ),
    (
        "devicesSeen",
        r#"SELECT encode(s.vault_id, 'hex') AS "vaultId", encode(s.device_id, 'hex') AS "deviceId",
            s.last_seen AS "lastSeen" FROM devices_seen s JOIN vaults v USING (vault_id)
            WHERE v.account = $1 ORDER BY 1, 2"#,
    ),
    (
        "people",
        r#"SELECT encode(m.vault_id, 'hex') AS "vaultId", encode(m.member_id, 'hex') AS "memberId",
            m.role, m.state, encode(m.label, 'base64') AS "sealedName",
            m.created_at AS "createdAt", m.changed_at AS "changedAt"
            FROM vault_members m JOIN vaults v USING (vault_id)
            WHERE v.account = $1 ORDER BY 1, m.created_at"#,
    ),
    (
        "memberships",
        r#"SELECT encode(vault_id, 'hex') AS "vaultId", encode(member_id, 'hex') AS "memberId",
            role, state, created_at AS "createdAt", changed_at AS "changedAt"
            FROM vault_members WHERE account = $1 ORDER BY created_at"#,
    ),
    (
        "uploads",
        r#"SELECT encode(s.vault_id, 'hex') AS "vaultId", encode(s.session_id, 'hex') AS "sessionId",
            encode(s.device_id, 'hex') AS "deviceId", s.state, s.last_activity AS "lastActivity"
            FROM upload_sessions s JOIN vaults v USING (vault_id)
            WHERE v.account = $1 AND s.state <> 'committed' ORDER BY s.last_activity"#,
    ),
    (
        "deletionPlans",
        r#"SELECT encode(p.vault_id, 'hex') AS "vaultId", encode(p.plan_id, 'hex') AS "planId",
            p.reason, p.state, p.created_at AS "createdAt", p.finished_at AS "finishedAt",
            p.deleted FROM deletion_plans p JOIN vaults v USING (vault_id)
            WHERE v.account = $1 ORDER BY p.created_at"#,
    ),
    (
        "webSessions",
        r#"SELECT created_at AS "createdAt", last_seen AS "lastSeen"
            FROM web_sessions WHERE account = $1 ORDER BY created_at"#,
    ),
    (
        "changes",
        r#"SELECT l.at, l.role AS "by", l.action, l.detail FROM account_audit l
            WHERE l.subject = (SELECT account_id FROM accounts WHERE account = $1)
            ORDER BY l.entry"#,
    ),
];

async fn records(state: &AppState, account: &Account) -> Result<Value> {
    let info = accounts::info(state, account).await?;
    let mut out = json!({
        "about": "Everything that this service holds about the account. The vaults come as folders of encrypted files beside it.",
        "madeAt": crate::now(),
        "issuer": state.oidc.issuer(),
        "subject": account.subject,
        "summary": info,
    });
    for (name, sql) in RECORDS {
        let whole = format!("SELECT coalesce(jsonb_agg(to_jsonb(x)), '[]'::jsonb) FROM ({sql}) x");
        let rows: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(whole))
            .bind(&account.key)
            .fetch_one(&state.db)
            .await?;
        out[*name] = rows;
    }
    Ok(out)
}

pub async fn get_records(State(state): State<SharedState>, headers: HeaderMap) -> Result<Response> {
    let account = state.oidc.account(&headers).await?;
    let mut r = Json(records(&state, &account).await?).into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(r)
}
