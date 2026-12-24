//! The people of a shared vault: invitations, the list of members and its
//! check on each request. The list is a second line. It never gives what a
//! signed grant does not give, and an account that is not in it finds nothing.

use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use drive_archive::model::{caps, AuthorityChange, Revision};
use drive_archive::{Digest, Id};
use drive_protocol as wire;
use sqlx::Row;

use crate::auth::Account;
use crate::problem::{Problem, Result};
use crate::vaults::{authorize, VaultIndex};
use crate::{parse_id, path_and_query, AppState, SharedState};

/// How long an invitation waits.
const INVITATION_DAYS: i32 = 7;
/// The most people of one vault, with open invitations.
const MOST_MEMBERS: i64 = 200;
const LABEL_BYTES: usize = 4096;

/// The capabilities that a role can have at most.
pub fn role_caps(role: &str) -> Option<u64> {
    match role {
        "read" => Some(caps::READ),
        "contribute" => Some(caps::READ | caps::CONTRIBUTE),
        "manage" => Some(caps::ALL),
        _ => None,
    }
}

/// A present member of a shared vault.
#[derive(Clone, Debug)]
pub struct Member {
    pub id: Id,
    pub caps: u64,
}

fn id_of(bytes: Vec<u8>) -> Result<Id> {
    Id::from_slice(&bytes).map_err(|e| Problem::internal(e.message))
}

/// Who an account is in a vault: none for its owner, else its membership. For
/// every other account the vault does not exist.
pub async fn standing(
    state: &AppState,
    vault: Id,
    owner: &str,
    account: &Account,
) -> Result<Option<Member>> {
    if account.key == owner {
        return Ok(None);
    }
    let row: Option<(Vec<u8>, String)> = sqlx::query_as(
        "SELECT member_id, role FROM vault_members \
         WHERE vault_id = $1 AND account = $2 AND state = 'active'",
    )
    .bind(vault.0.as_slice())
    .bind(&account.key)
    .fetch_optional(&state.db)
    .await?;
    let (id, role) = row.ok_or_else(Problem::not_found)?;
    Ok(Some(Member {
        id: id_of(id)?,
        caps: role_caps(&role).ok_or_else(Problem::not_found)?,
    }))
}

/// Whether an owner device approved `device` for this member.
pub async fn holds(state: &AppState, vault: Id, member: Id, device: Id) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pairings WHERE vault_id = $1 AND device_id = $2 \
         AND member_id = $3 AND state = 'approved')",
    )
    .bind(vault.0.as_slice())
    .bind(device.0.as_slice())
    .bind(member.0.as_slice())
    .fetch_one(&state.db)
    .await?)
}

/// Whether `device` was approved for a membership that `account` has or had.
/// A removed device reads its own removal by this.
pub async fn held(state: &AppState, vault: Id, account: &Account, device: Id) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pairings p JOIN vault_members m ON m.member_id = p.member_id \
         WHERE p.vault_id = $1 AND p.device_id = $2 AND m.account = $3 AND p.state = 'approved')",
    )
    .bind(vault.0.as_slice())
    .bind(device.0.as_slice())
    .bind(&account.key)
    .fetch_one(&state.db)
    .await?)
}

/// What a person with manage may not sign: the removal of a device of the
/// owner, another recovery recipient, and the end of a fork.
pub async fn check_manager(state: &AppState, index: &VaultIndex, rev: &Revision) -> Result<()> {
    let denied = |why: &str| Problem::new(StatusCode::FORBIDDEN, "grantDenied", why);
    if rev.continuation.is_some() {
        return Err(denied("only the owner of the folder settles its history"));
    }
    for entry in &rev.authority {
        match &entry.change {
            AuthorityChange::RecoveryPin { .. } => {
                return Err(denied(
                    "only the owner of the folder replaces its recovery key",
                ))
            }
            AuthorityChange::Revocation { grant_id, .. } => {
                let Some(g) = index.authority.grants.get(grant_id) else {
                    continue;
                };
                let of_member: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pairings WHERE vault_id = $1 \
                     AND device_id = $2 AND member_id IS NOT NULL)",
                )
                .bind(index.vault.0.as_slice())
                .bind(g.grant.device_id.0.as_slice())
                .fetch_one(&state.db)
                .await?;
                if !of_member {
                    return Err(denied(
                        "only the owner of the folder removes a device of the owner",
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Leaves out of a coverage what tells a member of the rest of the storage.
pub fn only_this_vault(mut c: wire::Coverage) -> wire::Coverage {
    for t in &mut c.targets {
        t.space = None;
        t.stored = None;
        t.quotas.clear();
        t.report = None;
        t.check = None;
        t.drain = None;
        t.last_error = None;
        t.extra_error = None;
        if t.role == "customer" {
            t.location.clear(); // The bucket of the owner.
        }
    }
    c.placement = None;
    c.usage = c.usage.map(own_usage);
    c.database_backup = None;
    c
}

/// A member learns that there is room or none, and not how much is used.
pub fn own_usage(_: wire::Usage) -> wire::Usage {
    wire::Usage {
        used_bytes: 0,
        reserved_bytes: 0,
        quota_bytes: wire::UNTOLD_QUOTA,
    }
}

fn parse_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| Problem::bad_request(format!("the body: {e}")))
}

async fn is_shared(state: &AppState, vault: Id) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT coalesce((SELECT shared FROM vaults WHERE vault_id = $1), false)",
    )
    .bind(vault.0.as_slice())
    .fetch_one(&state.db)
    .await?)
}

// -- inviteMember ---------------------------------------------------------------

pub async fn invite(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse> {
    let vault = parse_id(&vault)?;
    crate::catalog::reader(&state, vault, &method, &uri, &headers, &body, caps::MANAGE).await?;
    crate::accounts::may_store(&state, vault, &headers).await?;
    let req: wire::InviteMember = parse_json(&body)?;
    let member = parse_id(&req.member_id)?;
    let digest = Digest::parse_hex(&req.secret_digest)
        .map_err(|_| Problem::bad_request("the digest of the secret does not parse"))?;
    if role_caps(&req.role).is_none() {
        return Err(Problem::bad_request(
            "the role is read, contribute or manage",
        ));
    }
    if req.label.len() > LABEL_BYTES || !req.label.starts_with(b"age-encryption.org/v1\n") {
        return Err(Problem::bad_request("the name of the person is not sealed"));
    }
    if !is_shared(&state, vault).await? {
        return Err(Problem::conflict(
            "notShared",
            "only a shared folder takes people",
        ));
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("SELECT 1 FROM vaults WHERE vault_id = $1 FOR NO KEY UPDATE")
        .bind(vault.0.as_slice())
        .execute(&mut *tx)
        .await?;
    let have: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM vault_members WHERE vault_id = $1 AND (state = 'active' \
         OR state = 'invited' AND expires_at > now())",
    )
    .bind(vault.0.as_slice())
    .fetch_one(&mut *tx)
    .await?;
    if have >= MOST_MEMBERS {
        return Err(Problem::conflict(
            "tooManyMembers",
            "the folder has as many people as it can have",
        ));
    }
    let expires: Option<i64> = sqlx::query_scalar(
        "INSERT INTO vault_members (member_id, vault_id, role, label, secret_digest, state, \
         expires_at) VALUES ($1, $2, $3, $4, $5, 'invited', now() + make_interval(days => $6)) \
         ON CONFLICT DO NOTHING RETURNING extract(epoch FROM expires_at)::bigint",
    )
    .bind(member.0.as_slice())
    .bind(vault.0.as_slice())
    .bind(&req.role)
    .bind(&req.label)
    .bind(digest.0.as_slice())
    .bind(INVITATION_DAYS)
    .fetch_optional(&mut *tx)
    .await?;
    let expires = match expires {
        Some(at) => at,
        // A repeat after a lost answer has the same secret.
        None => sqlx::query_scalar(
            "SELECT extract(epoch FROM expires_at)::bigint FROM vault_members \
             WHERE member_id = $1 AND vault_id = $2 AND secret_digest = $3 AND role = $4",
        )
        .bind(member.0.as_slice())
        .bind(vault.0.as_slice())
        .bind(digest.0.as_slice())
        .bind(&req.role)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Problem::conflict("operationConflict", "this member exists"))?,
    };
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(wire::Invited {
            member_id: member.hex(),
            expires_at: expires as u64,
        }),
    ))
}

// -- acceptInvitation -------------------------------------------------------------

/// Makes the account of the session a member. Every refusal is the same, so
/// that nobody learns which vaults or invitations exist.
pub async fn accept(
    State(state): State<SharedState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::Membership>> {
    let account = state.oidc.account(&headers).await?;
    let req: wire::AcceptInvitation = parse_json(&body)?;
    let vault = parse_id(&req.vault_id)?;
    let secret = hex::decode(&req.secret)
        .ok()
        .filter(|s| s.len() == 32)
        .ok_or_else(|| Problem::bad_request("the secret is not 32 bytes of hex"))?;
    let digest = Digest::of(&secret);
    let done = |role: String| {
        Json(wire::Membership {
            vault_id: vault.hex(),
            role,
            shared: true,
        })
    };
    let mut tx = state.db.begin().await?;
    let row = sqlx::query(
        "SELECT m.member_id, m.role, m.state, m.account, m.expires_at > now(), v.account \
         FROM vault_members m JOIN vaults v ON v.vault_id = m.vault_id \
         WHERE m.vault_id = $1 AND m.secret_digest = $2 FOR UPDATE OF m",
    )
    .bind(vault.0.as_slice())
    .bind(digest.0.as_slice())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(Problem::not_found)?;
    let role: String = row.get(1);
    let now: String = row.get(2);
    if now == "active" && row.get::<Option<String>, _>(3).as_ref() == Some(&account.key) {
        return Ok(done(role)); // A repeat after a lost answer.
    }
    if now != "invited" || !row.get::<bool, _>(4) {
        return Err(Problem::not_found());
    }
    // Whoever has the secret may know that the folder exists.
    let already: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM vault_members WHERE vault_id = $1 AND account = $2 \
         AND state = 'active')",
    )
    .bind(vault.0.as_slice())
    .bind(&account.key)
    .fetch_one(&mut *tx)
    .await?;
    if already || row.get::<String, _>(5) == account.key {
        return Err(Problem::conflict(
            "alreadyMember",
            "this account has access to the folder already; the invitation is still unused",
        ));
    }
    sqlx::query(
        "UPDATE vault_members SET state = 'active', account = $2, changed_at = now() \
         WHERE member_id = $1",
    )
    .bind(row.get::<Vec<u8>, _>(0))
    .bind(&account.key)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(done(role))
}

// -- listMembers and listMemberships ------------------------------------------------

pub async fn list(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Members>> {
    let vault = parse_id(&vault)?;
    crate::catalog::reader(&state, vault, &method, &uri, &headers, &[], caps::READ).await?;
    let account = state.oidc.account(&headers).await?;
    let rows = sqlx::query(
        "SELECT member_id, role, label, CASE WHEN state = 'invited' AND expires_at <= now() \
         THEN 'expired' ELSE state END, extract(epoch FROM expires_at)::bigint, account \
         FROM vault_members WHERE vault_id = $1 ORDER BY created_at, member_id",
    )
    .bind(vault.0.as_slice())
    .fetch_all(&state.db)
    .await?;
    let members = rows
        .iter()
        .map(|r| {
            let now: String = r.get(3);
            wire::MemberInfo {
                member_id: hex::encode(r.get::<Vec<u8>, _>(0)),
                role: r.get(1),
                label: r.get(2),
                expires_at: (now == "invited").then(|| r.get::<i64, _>(4) as u64),
                me: r.get::<Option<String>, _>(5).as_ref() == Some(&account.key),
                state: now,
            }
        })
        .collect();
    Ok(Json(wire::Members {
        shared: is_shared(&state, vault).await?,
        members,
    }))
}

pub async fn memberships(
    State(state): State<SharedState>,
    headers: HeaderMap,
) -> Result<Json<wire::Memberships>> {
    let account = state.oidc.account(&headers).await?;
    let rows: Vec<(Vec<u8>, String, bool)> = sqlx::query_as(
        "SELECT vault_id, 'owner', shared FROM vaults WHERE account = $1 \
         UNION ALL SELECT vault_id, role, true FROM vault_members \
         WHERE account = $1 AND state = 'active' ORDER BY 3, 1",
    )
    .bind(&account.key)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(wire::Memberships {
        vaults: rows
            .into_iter()
            .map(|(vault, role, shared)| wire::Membership {
                vault_id: hex::encode(vault),
                role,
                shared,
            })
            .collect(),
    }))
}

// -- removeMember ---------------------------------------------------------------------

/// Ends a membership or an invitation, with the requests of the person to join.
async fn end(
    state: &AppState,
    vault: Id,
    member: Id,
    to: &str,
) -> Result<Json<wire::MemberRemoved>> {
    let mut tx = state.db.begin().await?;
    let now: Option<String> = sqlx::query_scalar(
        "UPDATE vault_members SET state = CASE WHEN state IN ('active', 'invited') THEN $3 \
         ELSE state END, changed_at = now() WHERE vault_id = $1 AND member_id = $2 RETURNING state",
    )
    .bind(vault.0.as_slice())
    .bind(member.0.as_slice())
    .bind(to)
    .fetch_optional(&mut *tx)
    .await?;
    let now = now.ok_or_else(Problem::not_found)?;
    sqlx::query(
        "UPDATE pairings SET state = 'rejected', decided_at = now() \
         WHERE member_id = $1 AND state = 'pending'",
    )
    .bind(member.0.as_slice())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(wire::MemberRemoved { state: now }))
}

pub async fn remove(
    State(state): State<SharedState>,
    Path((vault, member)): Path<(String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<wire::MemberRemoved>> {
    let (vault, member) = (parse_id(&vault)?, parse_id(&member)?);
    crate::catalog::reader(&state, vault, &method, &uri, &headers, &body, caps::MANAGE).await?;
    end(&state, vault, member, "removed").await
}

/// The account of a member gives up its access. It needs no device, so that
/// a person whose computer is lost can leave too.
pub async fn leave(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    headers: HeaderMap,
) -> Result<Json<wire::MemberRemoved>> {
    let account = state.oidc.account(&headers).await?;
    let vault = parse_id(&vault)?;
    let member: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT member_id FROM vault_members WHERE vault_id = $1 AND account = $2 \
         AND state = 'active'",
    )
    .bind(vault.0.as_slice())
    .bind(&account.key)
    .fetch_optional(&state.db)
    .await?;
    let member = id_of(member.ok_or_else(Problem::not_found)?)?;
    end(&state, vault, member, "left").await
}

/// As [`authorize`] for a request that a member may make too, with whether a
/// member made it.
pub async fn by_member(
    state: &AppState,
    vault: Id,
    method: &Method,
    uri: &axum::http::Uri,
    headers: &HeaderMap,
    need: u64,
) -> Result<bool> {
    let index = {
        let slot = state.vaults.slot(vault);
        let mut slot = slot.lock().await;
        crate::vaults::index_of(state, &mut slot, vault).await?
    };
    let who = authorize(
        state,
        &index,
        headers,
        method,
        &path_and_query(uri),
        &[],
        need,
    )
    .await?;
    Ok(who.member.is_some())
}
