//! Garbage collection. The service cannot read what references an object,
//! so it deletes only through a deletion plan that an owner device signed
//! at a committed revision. Every plan runs first as a dry run at
//! submission. After the deletion grace the executor revalidates the plan
//! against everything it can see without plaintext, and deletes nothing
//! when anything is uncertain:
//!
//! - an object that a revision after the plan's revision references, or
//!   that a snapshot at or after it lists, makes the plan stale; a stale
//!   plan halts all deletion of the vault until the owner cancels it;
//! - a manifest of such a revision or snapshot that the database does not
//!   know, or whose objects cannot be resolved, makes the plan stale too:
//!   nobody knows what it needs;
//! - a target that does not cover the plan's revision yet, or a revision
//!   that is not visible yet, makes the plan wait.
//!
//! Failed staging attempts are removed separately, after the abandoned
//! staging period and a fresh check that no accepted revision names them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

use axum::body::Bytes as BodyBytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::Json;
use drive_archive::model::{caps, Manifest, Revision, Snapshot};
use drive_archive::{layout, Digest, Id};
use drive_protocol as wire;
use drive_protocol::plan::DeletionPlan;
use futures::{StreamExt, TryStreamExt};
use sqlx::Row;

use crate::problem::{Problem, Result};
use crate::vaults::{authorize, index_of};
use crate::{fault, parse_id, path_and_query, AppState, SharedState};

type Res<T> = std::result::Result<T, String>;

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

/// The objects that the manifests with these digests list, each with one
/// manifest that lists it. The inner error says why the objects of a
/// manifest are not known for certain. `by` names the record that references
/// each manifest.
async fn objects_of(
    state: &AppState,
    vault: Id,
    by: &BTreeMap<Digest, String>,
) -> Res<std::result::Result<BTreeMap<Id, Digest>, String>> {
    let mut out = BTreeMap::new();
    let all: Vec<&Digest> = by.keys().collect();
    // Manifests can be large; a few at a time are in memory.
    for some in all.chunks(50) {
        let digests: Vec<Vec<u8>> = some.iter().map(|d| d.0.to_vec()).collect();
        let rows = sqlx::query(
            "SELECT m.digest, m.record_key, m.bytes, m.segments, \
               ARRAY(SELECT object_id FROM receipts c WHERE c.session_id = m.session_id) \
             FROM manifests m WHERE m.vault_id = $1 AND m.digest = ANY($2)",
        )
        .bind(vault.0.as_slice())
        .bind(&digests)
        .fetch_all(&state.db)
        .await
        .map_err(e)?;
        let mut left: BTreeSet<Digest> = some.iter().map(|d| **d).collect();
        for r in rows {
            let digest = Digest::from_slice(&r.get::<Vec<u8>, _>(0)).map_err(|x| x.message)?;
            left.remove(&digest);
            let unsure = |what: &str| {
                format!(
                    "{} references manifest {}, {what}",
                    by[&digest],
                    digest.short()
                )
            };
            let mut receipts = BTreeSet::new();
            for o in r.get::<Vec<Vec<u8>>, _>(4) {
                receipts.insert(Id::from_slice(&o).map_err(|x| x.message)?);
            }
            // The signed record says what it needs. The index of the
            // database counts only where no target gives the record.
            let listed = match listed(state, &digest, &r.get::<String, _>(1), r.get(2)).await {
                Some(ids) => ids,
                None => {
                    let names: Vec<String> = serde_json::from_value(r.get(3)).unwrap_or_default();
                    let ids: BTreeSet<Id> =
                        names.iter().filter_map(|n| Id::parse_hex(n).ok()).collect();
                    if ids.len() != names.len() || ids.len() != receipts.len() {
                        return Ok(Err(unsure(
                            "which no storage target gives and whose stored receipts are not complete",
                        )));
                    }
                    ids
                }
            };
            if !listed.is_subset(&receipts) {
                return Ok(Err(unsure(
                    "which lists an object without a stored receipt",
                )));
            }
            for id in receipts {
                out.entry(id).or_insert(digest);
            }
        }
        if let Some(d) = left.first() {
            return Ok(Err(unknown(&by[d], d)));
        }
    }
    Ok(Ok(out))
}

fn unknown(by: &str, manifest: &Digest) -> String {
    format!(
        "{by} references manifest {}, which the database does not know",
        manifest.short()
    )
}

/// The objects that a signed manifest lists, from the copy in the database
/// or from the first target that has its exact bytes.
async fn listed(
    state: &AppState,
    digest: &Digest,
    key: &str,
    kept: Option<Vec<u8>>,
) -> Option<BTreeSet<Id>> {
    let bytes = match kept.filter(|b| Digest::of(b) == *digest) {
        Some(b) => b.into(),
        None => crate::transfer::read_whole(state, key, digest)
            .await
            .ok()??,
    };
    let m = Manifest::open(&bytes).ok()?.manifest;
    Some(m.segments.iter().map(|s| s.object_id).collect())
}

/// The manifests that the revisions after `revision`, and the snapshots at
/// or after it, reference, each with the first record that names it. The
/// inner error names a record that does not open.
async fn references(
    state: &AppState,
    vault: Id,
    revision: i64,
) -> Res<std::result::Result<BTreeMap<Digest, String>, String>> {
    let mut out: BTreeMap<Digest, String> = BTreeMap::new();
    let rows = sqlx::query(
        "SELECT 0, number, bytes FROM revisions WHERE vault_id = $1 AND number > $2 \
         UNION ALL SELECT 1, number, bytes FROM extra_records \
           WHERE vault_id = $1 AND kind = 'snapshot' AND number >= $2 ORDER BY 1, 2",
    )
    .bind(vault.0.as_slice())
    .bind(revision)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    for r in rows {
        let (kind, n): (i32, i64) = (r.get(0), r.get(1));
        let bytes: Vec<u8> = r.get(2);
        let (by, named) = if kind == 0 {
            let named = Revision::open(&bytes).map(|o| o.revision.manifest_digests);
            (format!("revision {n}"), named)
        } else {
            let named = Snapshot::open(&bytes).map(|o| o.snapshot.manifest_digests);
            (format!("the snapshot of revision {n}"), named)
        };
        let Ok(named) = named else {
            return Ok(Err(format!("{by} does not open")));
        };
        for d in named {
            out.entry(d).or_insert_with(|| by.clone());
        }
    }
    // What the owner gave up is shown to devices for a while. A manifest of
    // it that no storage had when the service took it in helps no reader, so
    // it keeps nothing.
    let rows = sqlx::query(
        "SELECT number, bytes FROM abandoned_revisions WHERE vault_id = $1 AND number > $2",
    )
    .bind(vault.0.as_slice())
    .bind(revision)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    let mut given_up: BTreeMap<Digest, String> = BTreeMap::new();
    for r in rows {
        let by = format!("the abandoned revision {}", r.get::<i64, _>(0));
        let Ok(opened) = Revision::open(&r.get::<Vec<u8>, _>(1)) else {
            return Ok(Err(format!("{by} does not open")));
        };
        for d in opened.revision.manifest_digests {
            given_up.entry(d).or_insert_with(|| by.clone());
        }
    }
    let known: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT digest FROM manifests WHERE vault_id = $1 AND digest = ANY($2)")
            .bind(vault.0.as_slice())
            .bind(given_up.keys().map(|d| d.0.to_vec()).collect::<Vec<_>>())
            .fetch_all(&state.db)
            .await
            .map_err(e)?;
    let known: HashSet<Vec<u8>> = known.into_iter().collect();
    for (d, by) in given_up {
        if known.contains(d.0.as_slice()) {
            out.entry(d).or_insert(by);
        }
    }
    Ok(Ok(out))
}

/// The report of a plan of a vault whose references are not certain: it
/// keeps everything.
fn uncertain(plan: &DeletionPlan, why: String) -> wire::PlanReport {
    let why = format!("{why}, so what it needs is not certain");
    let keep = |l: &drive_protocol::plan::Locator| wire::LocatorEntry {
        target_id: l.target_id.clone(),
        key: l.key.clone(),
        length: l.length,
        reason: Some(why.clone()),
    };
    wire::PlanReport {
        keep: plan.locators.iter().map(keep).collect(),
        stale: Some(why),
        ..Default::default()
    }
}

/// What deleting the plan's locators would do now.
pub async fn validate(state: &AppState, plan: &DeletionPlan, dry: bool) -> Res<wire::PlanReport> {
    let vault = plan.vault_id;
    let mut report = wire::PlanReport::default();
    let digest: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT digest FROM revisions WHERE vault_id = $1 AND number = $2 AND state = 'visible'",
    )
    .bind(vault.0.as_slice())
    .bind(plan.number as i64)
    .fetch_optional(&state.db)
    .await
    .map_err(e)?;
    if digest.as_deref() != Some(plan.revision_digest.0.as_slice()) {
        report.stale = Some(format!(
            "revision {} with the plan's digest is not a visible revision",
            plan.number
        ));
        return Ok(report);
    }
    let unsettled: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM revisions WHERE vault_id = $1 AND state <> 'visible'",
    )
    .bind(vault.0.as_slice())
    .fetch_one(&state.db)
    .await
    .map_err(e)?;
    if unsettled > 0 {
        report.waiting = Some("a revision is still being published".into());
    }
    // Every target must cover the plan's revision, so that no replica job
    // still needs a planned object.
    for (at, t) in state.targets.iter().enumerate().skip(1) {
        if !state.takes(at) {
            continue;
        }
        let covered: i64 = sqlx::query_scalar(
            "SELECT coalesce((SELECT covered FROM replica_progress WHERE vault_id = $1 AND target_id = $2), 0)",
        )
        .bind(vault.0.as_slice())
        .bind(t.target_id())
        .fetch_one(&state.db)
        .await
        .map_err(e)?;
        // A copy that has everything but objects of this very plan never gets
        // further without it.
        let only_planned = {
            let missing: Vec<String> = sqlx::query_scalar(
                "SELECT key FROM missing_objects WHERE vault_id = $1 AND target_id = $2",
            )
            .bind(vault.0.as_slice())
            .bind(t.target_id())
            .fetch_all(&state.db)
            .await
            .map_err(e)?;
            let planned: HashSet<&str> = plan.locators.iter().map(|l| l.key.as_str()).collect();
            !missing.is_empty() && missing.iter().all(|k| planned.contains(k.as_str()))
        };
        if covered < plan.number as i64 && !only_planned && report.waiting.is_none() {
            report.waiting = Some(format!(
                "target {} covers revision {covered}, before the plan's revision {}",
                t.target_id(),
                plan.number
            ));
        }
    }
    // What revisions after the plan, and snapshots at or after it, still
    // reference.
    let later = match references(state, vault, plan.number as i64).await? {
        Ok(l) => l,
        Err(why) => return Ok(uncertain(plan, why)),
    };
    let why_live: BTreeMap<Id, String> = match objects_of(state, vault, &later).await? {
        Ok(live) => live
            .into_iter()
            .map(|(id, d)| (id, later[&d].clone()))
            .collect(),
        Err(why) => return Ok(uncertain(plan, why)),
    };
    let prefix = format!("{}{}/", layout::OBJECTS_PREFIX, vault.hex());
    let object_of = |key: &str| {
        key.strip_prefix(&prefix)
            .and_then(|o| Id::parse_hex(o).ok())
    };
    let named: Vec<Vec<u8>> = plan
        .locators
        .iter()
        .filter_map(|l| object_of(&l.key))
        .map(|o| o.0.to_vec())
        .collect();
    let mut stored: HashMap<(Vec<u8>, i64, Vec<u8>), bool> = HashMap::new();
    let rows: Vec<(Vec<u8>, i64, Vec<u8>, bool)> = sqlx::query_as(
        "SELECT c.object_id, c.length, c.digest, c.deleted_at IS NOT NULL FROM receipts c \
         JOIN upload_sessions s ON s.session_id = c.session_id \
         WHERE s.vault_id = $1 AND c.object_id = ANY($2)",
    )
    .bind(vault.0.as_slice())
    .bind(&named)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    for (object, length, digest, gone) in rows {
        let all_gone = stored.entry((object, length, digest)).or_insert(true);
        *all_gone &= gone;
    }
    for l in &plan.locators {
        let entry = |reason: Option<String>| wire::LocatorEntry {
            target_id: l.target_id.clone(),
            key: l.key.clone(),
            length: l.length,
            reason,
        };
        if !state.targets.iter().any(|t| t.target_id() == l.target_id) {
            report.keep.push(entry(Some("no such target".into())));
            continue;
        }
        let Some(object) = object_of(&l.key) else {
            report
                .keep
                .push(entry(Some("not an object of this vault".into())));
            continue;
        };
        match stored.get(&(object.0.to_vec(), l.length as i64, l.digest.0.to_vec())) {
            None => {
                report.keep.push(entry(Some(
                    "not a stored object with this length and digest".into(),
                )));
                continue;
            }
            // Once a plan runs, its own marks are among them: it goes on
            // after an interruption and looks at every place itself.
            Some(true) if dry => {
                report.keep.push(entry(Some("already deleted".into())));
                continue;
            }
            Some(_) => {}
        }
        if let Some(by) = why_live.get(&object) {
            let reason = format!("{by} references it");
            if report.stale.is_none() {
                report.stale = Some(format!("{} is referenced again: {reason}", l.key));
            }
            report.keep.push(entry(Some(reason)));
            continue;
        }
        report.bytes += l.length;
        report.delete.push(entry(None));
    }
    // A target that was added after the signature has a copy too. The plan
    // proves that nothing needs the object, wherever it is.
    let named: BTreeSet<(String, String)> = report
        .delete
        .iter()
        .chain(&report.keep)
        .map(|l| (l.target_id.clone(), l.key.clone()))
        .collect();
    let objects: BTreeMap<String, u64> = report
        .delete
        .iter()
        .map(|l| (l.key.clone(), l.length))
        .collect();
    for t in &state.targets {
        for (key, length) in &objects {
            if named.contains(&(t.target_id().to_string(), key.clone())) {
                continue;
            }
            report.bytes += length;
            report.delete.push(wire::LocatorEntry {
                target_id: t.target_id().into(),
                key: key.clone(),
                length: *length,
                reason: None,
            });
        }
    }
    Ok(report)
}

// -- HTTP --------------------------------------------------------------------------

pub async fn submit_plan(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<(StatusCode, Json<wire::PlanInfo>)> {
    let vault = parse_id(&vault)?;
    let index = {
        let slot = state.vaults.slot(vault);
        let mut slot = slot.lock().await;
        index_of(&state, &mut slot, vault).await?
    };
    let who = authorize(
        &state,
        &index,
        &headers,
        &method,
        &path_and_query(&uri),
        &body,
        caps::MANAGE,
    )
    .await?;
    let req: wire::SubmitPlan = serde_json::from_slice(&body)
        .map_err(|x| Problem::bad_request(format!("the body: {x}")))?;
    let plan = DeletionPlan::decode(&req.plan)
        .map_err(|x| Problem::bad_request(format!("the plan: {}", x.message)))?;
    if plan.vault_id != vault || plan.signer_device != who.device {
        return Err(Problem::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "bindingMismatch",
            "the plan names another vault or another signer",
        ));
    }
    let keys = index.device_keys(who.device, caps::MANAGE, crate::now());
    if !keys
        .iter()
        .any(|k| DeletionPlan::verify(&req.plan, &req.signature, k).is_ok())
    {
        return Err(Problem::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "signatureInvalid",
            "the plan is not signed by an owner device of the vault",
        ));
    }
    if plan.locators.is_empty() || plan.locators.len() > 100_000 {
        return Err(Problem::bad_request("a plan names 1 to 100000 locators"));
    }
    // Every plan runs first as a dry run.
    let report = validate(&state, &plan, true)
        .await
        .map_err(Problem::internal)?;
    let state_name = if report.stale.is_some() {
        "stale"
    } else {
        "pending"
    };
    let execute_after = crate::now() + state.limits.deletion_grace_seconds;
    sqlx::query(
        "INSERT INTO deletion_plans (plan_id, vault_id, number, signer_device, reason, plan, signature, \
         state, execute_after, report) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, to_timestamp($9), $10) \
         ON CONFLICT (plan_id) DO NOTHING",
    )
    .bind(plan.plan_id.0.as_slice())
    .bind(vault.0.as_slice())
    .bind(plan.number as i64)
    .bind(who.device.0.as_slice())
    .bind(&plan.reason)
    .bind(&req.plan)
    .bind(&req.signature)
    .bind(state_name)
    .bind(execute_after as f64)
    .bind(serde_json::to_value(&report).map_err(|x| Problem::internal(x.to_string()))?)
    .execute(&state.db)
    .await?;
    // The identifier of another plan gives that plan to nobody.
    let kept: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT plan FROM deletion_plans WHERE plan_id = $1")
            .bind(plan.plan_id.0.as_slice())
            .fetch_optional(&state.db)
            .await?;
    if kept.as_deref() != Some(req.plan.as_slice()) {
        return Err(Problem::conflict(
            "operationConflict",
            "a plan with this identifier exists with other bytes",
        ));
    }
    let info = plan_info(&state, vault, plan.plan_id).await?;
    Ok((StatusCode::CREATED, Json(info)))
}

async fn plan_info(state: &AppState, vault: Id, plan: Id) -> Result<wire::PlanInfo> {
    let r = sqlx::query(
        "SELECT plan_id, number, state, reason, extract(epoch from execute_after)::bigint, report, deleted \
         FROM deletion_plans WHERE plan_id = $1 AND vault_id = $2",
    )
    .bind(plan.0.as_slice())
    .bind(vault.0.as_slice())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(Problem::not_found)?;
    Ok(row_info(&r))
}

fn row_info(r: &sqlx::postgres::PgRow) -> wire::PlanInfo {
    wire::PlanInfo {
        plan_id: hex::encode(r.get::<Vec<u8>, _>(0)),
        revision: r.get::<i64, _>(1) as u64,
        state: r.get(2),
        reason: r.get(3),
        execute_after: r.get::<i64, _>(4) as u64,
        report: serde_json::from_value(r.get::<serde_json::Value, _>(5)).unwrap_or_default(),
        deleted: r.get::<i64, _>(6) as u64,
    }
}

async fn halted(state: &AppState, vault: Id) -> Result<Option<String>> {
    let r: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT report FROM deletion_plans WHERE vault_id = $1 AND state = 'stale' \
         ORDER BY created_at LIMIT 1",
    )
    .bind(vault.0.as_slice())
    .fetch_optional(&state.db)
    .await?;
    Ok(r.map(|v| {
        let report: wire::PlanReport = serde_json::from_value(v).unwrap_or_default();
        format!(
            "a stale deletion plan halts all deletion: {}",
            report.stale.unwrap_or_default()
        )
    }))
}

pub async fn list_plans(
    State(state): State<SharedState>,
    Path(vault): Path<String>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<wire::Plans>> {
    let vault = parse_id(&vault)?;
    crate::catalog::reader(&state, vault, &method, &uri, &headers, &[], caps::READ).await?;
    let rows = sqlx::query(
        "SELECT plan_id, number, state, reason, extract(epoch from execute_after)::bigint, report, deleted \
         FROM deletion_plans WHERE vault_id = $1 ORDER BY created_at",
    )
    .bind(vault.0.as_slice())
    .fetch_all(&state.db)
    .await?;
    Ok(Json(wire::Plans {
        plans: rows.iter().map(row_info).collect(),
        halted: halted(&state, vault).await?,
    }))
}

pub async fn cancel_plan(
    State(state): State<SharedState>,
    Path((vault, plan)): Path<(String, String)>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: BodyBytes,
) -> Result<Json<wire::PlanInfo>> {
    let vault = parse_id(&vault)?;
    let plan = parse_id(&plan)?;
    crate::catalog::reader(&state, vault, &method, &uri, &headers, &body, caps::MANAGE).await?;
    sqlx::query(
        "UPDATE deletion_plans SET state = 'canceled', finished_at = now() \
         WHERE plan_id = $1 AND vault_id = $2 AND state IN ('pending', 'stale')",
    )
    .bind(plan.0.as_slice())
    .bind(vault.0.as_slice())
    .execute(&state.db)
    .await?;
    Ok(Json(plan_info(&state, vault, plan).await?))
}

// -- execution ---------------------------------------------------------------------

/// Runs every plan whose grace has passed, unless a stale plan halts its
/// vault.
pub async fn run_plans(state: &AppState) -> Res<usize> {
    let mut done = 0;
    loop {
        let Some(row) = sqlx::query(
            "UPDATE deletion_plans SET state = 'executing', lease_epoch = lease_epoch + 1, \
             lease_until = now() + interval '10 minutes' \
             WHERE plan_id = (SELECT plan_id FROM deletion_plans p WHERE \
               (p.state = 'pending' OR (p.state = 'executing' AND p.lease_until < now())) \
               AND p.execute_after <= now() AND (p.not_before IS NULL OR p.not_before <= now()) \
               AND NOT EXISTS (SELECT 1 FROM deletion_plans s WHERE s.vault_id = p.vault_id AND s.state = 'stale') \
               AND NOT EXISTS (SELECT 1 FROM vault_holds h WHERE h.vault_id = p.vault_id) \
               AND NOT EXISTS (SELECT 1 FROM vaults v JOIN accounts a ON a.account = v.account \
                 WHERE v.vault_id = p.vault_id \
                 AND (a.suspended_at IS NOT NULL OR a.closing_since IS NOT NULL)) \
               ORDER BY p.created_at LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING plan_id, plan, lease_epoch",
        )
        .fetch_optional(&state.db)
        .await
        .map_err(e)?
        else {
            return Ok(done);
        };
        let plan_id: Vec<u8> = row.get(0);
        let plan = DeletionPlan::decode(&row.get::<Vec<u8>, _>(1)).map_err(|x| x.message)?;
        let epoch: i64 = row.get(2);
        // A long plan runs in batches. No commit runs during one, and when
        // anything was added since the last look, the plan is looked at again.
        let mut seen = None;
        let mut report = wire::PlanReport::default();
        let mut deleted = 0;
        let mut at = 0;
        let finished = loop {
            let slot = state.vaults.slot(plan.vault_id);
            let held = slot.lock().await;
            let now = Some(state_of(state, plan.vault_id).await?);
            if now != seen {
                let done: Vec<wire::LocatorEntry> = report.delete.drain(..at).collect();
                let mut again = validate(state, &plan, false).await?;
                again.delete.retain(|l| {
                    !done
                        .iter()
                        .any(|d| d.key == l.key && d.target_id == l.target_id)
                });
                again.delete.splice(0..0, done);
                report = again;
                if now.is_some_and(|(_, _, stale)| stale > 0) && report.stale.is_none() {
                    report.waiting = Some("another plan of this vault is stale".into());
                }
                if report.stale.is_none() && report.waiting.is_none() {
                    mark_deleted(state, &report.delete).await?;
                } else {
                    unmark(state, &report.delete[at..]).await?;
                    break false;
                }
                seen = now;
            }
            // The lease epoch fences a stale executor before each batch.
            let mine = sqlx::query(
                "UPDATE deletion_plans SET lease_until = now() + interval '10 minutes' \
                 WHERE plan_id = $1 AND lease_epoch = $2 AND state = 'executing'",
            )
            .bind(&plan_id)
            .bind(epoch)
            .execute(&state.db)
            .await
            .map_err(e)?
            .rows_affected();
            if mine == 0 {
                return Err("another executor took over the plan".into());
            }
            let end = (at + BATCH).min(report.delete.len());
            let mut batch = Vec::new();
            for l in &report.delete[at..end] {
                batch.push(delete_one(state, &plan_id, &plan, l));
            }
            // Requests for the vault wait meanwhile, so the copies go side by
            // side.
            let did: Vec<bool> = futures::stream::iter(batch)
                .buffer_unordered(8)
                .try_collect()
                .await?;
            deleted += did.into_iter().filter(|d| *d).count() as i64;
            at = end;
            if at == report.delete.len() {
                break true;
            }
            drop(held);
            fault::pause("between-batches").await;
        };
        if let Some(why) = &report.stale {
            tracing::warn!("deletion plan {} is stale: {why}", hex::encode(&plan_id));
            finish(state, &plan_id, epoch, "stale", &report, deleted).await?;
            continue;
        }
        if !finished {
            sqlx::query(
                "UPDATE deletion_plans SET state = 'pending', report = $3, deleted = deleted + $4, \
                 not_before = now() + interval '30 seconds' WHERE plan_id = $1 AND lease_epoch = $2",
            )
            .bind(&plan_id)
            .bind(epoch)
            .bind(serde_json::to_value(&report).map_err(e)?)
            .bind(deleted)
            .execute(&state.db)
            .await
            .map_err(e)?;
            continue;
        }
        finish(state, &plan_id, epoch, "done", &report, deleted).await?;
        done += 1;
    }
}

/// How many copies a plan deletes before it looks again.
const BATCH: usize = 100;

/// What can make a plan wrong: how many revisions, also abandoned ones, and
/// other signed records the vault has, and how many of its plans are stale.
/// A continuation that takes the place of the head adds to the first.
async fn state_of(state: &AppState, vault: Id) -> Res<(i64, i64, i64)> {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM revisions WHERE vault_id = $1) \
             + (SELECT count(*) FROM abandoned_revisions WHERE vault_id = $1), \
           (SELECT count(*) FROM extra_records WHERE vault_id = $1), \
           (SELECT count(*) FROM deletion_plans WHERE vault_id = $1 AND state = 'stale')",
    )
    .bind(vault.0.as_slice())
    .fetch_one(&state.db)
    .await
    .map_err(e)
}

/// Deletes one copy and logs it. False when its target is not configured.
async fn delete_one(
    state: &AppState,
    plan_id: &[u8],
    plan: &DeletionPlan,
    l: &wire::LocatorEntry,
) -> Res<bool> {
    let Some(target) = state.targets.iter().find(|t| t.target_id() == l.target_id) else {
        return Ok(false);
    };
    let result = match target.stat(&l.key).await {
        Ok(None) => "absent".to_string(),
        Ok(Some(_)) => match target.delete_exact_replica(&l.key, None).await {
            Ok(()) => "deleted".to_string(),
            Err(x) => format!("failed: {x}"),
        },
        Err(x) => format!("failed: {x}"),
    };
    sqlx::query(
        "INSERT INTO deletion_log (plan_id, vault_id, target_id, key, result) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(plan_id)
    .bind(plan.vault_id.0.as_slice())
    .bind(&l.target_id)
    .bind(&l.key)
    .bind(&result)
    .execute(&state.db)
    .await
    .map_err(e)?;
    if result.starts_with("failed") {
        return Err(format!(
            "deletion of {} at {}: {result}",
            l.key, l.target_id
        ));
    }
    sqlx::query("DELETE FROM replicas WHERE target_id = $1 AND key = $2")
        .bind(&l.target_id)
        .bind(&l.key)
        .execute(&state.db)
        .await
        .map_err(e)?;
    state.round("plans");
    fault::point("after-delete");
    Ok(true)
}

/// Takes the mark back from objects that a plan leaves alone after all, but
/// never from one of which a copy is gone.
async fn unmark(state: &AppState, left: &[wire::LocatorEntry]) -> Res<()> {
    let keys: Vec<&str> = left.iter().map(|l| l.key.as_str()).collect();
    let objects: Vec<Vec<u8>> = keys
        .iter()
        .filter_map(|k| k.rsplit('/').next())
        .filter_map(|o| hex::decode(o).ok())
        .collect();
    sqlx::query(
        "UPDATE receipts c SET deleted_at = NULL WHERE c.object_id = ANY($1) AND NOT EXISTS ( \
           SELECT 1 FROM deletion_log d WHERE d.key = ANY($2) \
             AND right(d.key, 32) = encode(c.object_id, 'hex') AND d.result IN ('deleted', 'absent')) \
         AND NOT EXISTS (SELECT 1 FROM staging_removed r WHERE r.object_id = c.object_id)",
    )
    .bind(&objects)
    .bind(&keys)
    .execute(&state.db)
    .await
    .map_err(e)?;
    Ok(())
}

/// Marks the receipts of the objects that a plan is about to delete. They
/// leave the quota, and no commit can name them again.
async fn mark_deleted(state: &AppState, delete: &[wire::LocatorEntry]) -> Res<()> {
    let objects: BTreeSet<Vec<u8>> = delete
        .iter()
        .filter_map(|l| l.key.rsplit('/').next())
        .filter_map(|o| hex::decode(o).ok())
        .collect();
    sqlx::query(
        "UPDATE receipts SET deleted_at = now() WHERE object_id = ANY($1) AND deleted_at IS NULL",
    )
    .bind(objects.into_iter().collect::<Vec<_>>())
    .execute(&state.db)
    .await
    .map_err(e)?;
    Ok(())
}

async fn finish(
    state: &AppState,
    plan_id: &[u8],
    epoch: i64,
    to: &str,
    report: &wire::PlanReport,
    deleted: i64,
) -> Res<()> {
    sqlx::query(
        "UPDATE deletion_plans SET state = $3, report = $4, deleted = deleted + $5, finished_at = now() \
         WHERE plan_id = $1 AND lease_epoch = $2",
    )
    .bind(plan_id)
    .bind(epoch)
    .bind(to)
    .bind(serde_json::to_value(report).map_err(e)?)
    .bind(deleted)
    .execute(&state.db)
    .await
    .map_err(e)?;
    Ok(())
}

/// True when an executed plan deleted the key: the replicator then skips
/// it instead of looking for a copy that no longer exists.
pub async fn deleted_by_plan(state: &AppState, key: &str) -> Res<bool> {
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM deletion_log WHERE key = $1 AND result IN ('deleted', 'absent')",
    )
    .bind(key)
    .fetch_one(&state.db)
    .await
    .map_err(e)?;
    Ok(n > 0)
}

/// The digests of the manifests that the accepted revisions and snapshots of
/// a vault name.
#[derive(Default)]
struct Named {
    upto: i64,
    snapshots: i64,
    /// Why it is not certain what the vault needs. Then nothing goes: an
    /// upload that a revision names can look like one that nobody finished.
    unsure: Option<String>,
    /// How many abandoned revisions were taken in. When there are more, the
    /// numbers after the continuation belong to other revisions. A manifest
    /// that only they name can be unknown: no storage had it.
    abandoned: usize,
    digests: HashSet<Vec<u8>>,
}

impl Named {
    /// Takes in the revisions since the last call.
    async fn read_on(&mut self, db: &mut sqlx::PgConnection, vault: Id) -> Res<()> {
        let given_up: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT bytes FROM abandoned_revisions WHERE vault_id = $1")
                .bind(vault.0.as_slice())
                .fetch_all(&mut *db)
                .await
                .map_err(e)?;
        if given_up.len() != self.abandoned {
            self.abandoned = given_up.len();
            self.upto = 0;
            for bytes in &given_up {
                let opened = Revision::open(bytes).map_err(|x| x.message)?;
                let named = opened.revision.manifest_digests;
                self.digests.extend(named.iter().map(|d| d.0.to_vec()));
            }
        }
        let mut new: BTreeMap<Digest, String> = BTreeMap::new();
        {
            let mut rows = sqlx::query(
                "SELECT number, bytes FROM revisions WHERE vault_id = $1 AND number > $2 ORDER BY number",
            )
            .bind(vault.0.as_slice())
            .bind(self.upto)
            .fetch(&mut *db);
            while let Some(r) = rows.try_next().await.map_err(e)? {
                let opened = Revision::open(&r.get::<Vec<u8>, _>(1)).map_err(|x| x.message)?;
                self.upto = r.get(0);
                for d in opened.revision.manifest_digests {
                    new.entry(d)
                        .or_insert_with(|| format!("revision {}", self.upto));
                }
            }
        }
        let snapshots: Vec<(i64, Vec<u8>)> = sqlx::query_as(
            "SELECT number, bytes FROM extra_records WHERE vault_id = $1 AND kind = 'snapshot' \
             AND (SELECT count(*) FROM extra_records WHERE vault_id = $1 AND kind = 'snapshot') <> $2",
        )
        .bind(vault.0.as_slice())
        .bind(self.snapshots)
        .fetch_all(&mut *db)
        .await
        .map_err(e)?;
        if !snapshots.is_empty() {
            self.snapshots = snapshots.len() as i64;
        }
        for (n, bytes) in snapshots {
            let opened = Snapshot::open(&bytes).map_err(|x| x.message)?;
            for d in opened.snapshot.manifest_digests {
                new.entry(d)
                    .or_insert_with(|| format!("the snapshot of revision {n}"));
            }
        }
        if new.is_empty() {
            return Ok(());
        }
        let digests: Vec<Vec<u8>> = new.keys().map(|d| d.0.to_vec()).collect();
        let lost: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT d FROM unnest($2::bytea[]) d WHERE NOT EXISTS (SELECT 1 FROM manifests m \
               WHERE m.vault_id = $1 AND m.digest = d) LIMIT 1",
        )
        .bind(vault.0.as_slice())
        .bind(&digests)
        .fetch_optional(&mut *db)
        .await
        .map_err(e)?;
        self.digests.extend(digests);
        if let Some(d) = lost.filter(|_| self.unsure.is_none()) {
            let d = Digest::from_slice(&d).map_err(|x| x.message)?;
            let why = unknown(&new[&d], &d);
            tracing::warn!("the unfinished uploads of vault {vault} stay: {why}");
            self.unsure = Some(why);
        }
        Ok(())
    }
}

/// How many ended sessions one look takes, the oldest first.
const SESSIONS: i64 = 1000;

/// Removes failed staging attempts after the abandoned staging period:
/// attempts that lost to another, and the objects of sessions that ended
/// without a commit. The database gives an object up first, in one
/// transaction, and storage deletes it after that. A stop in between leaves
/// an object that the next run deletes, never a file without its data.
pub async fn clean_staging(state: &AppState) -> Res<usize> {
    let old = state.limits.abandoned_staging_seconds as f64;
    let mut named: BTreeMap<Id, Named> = BTreeMap::new();
    loop {
        let rows = sqlx::query(
            "SELECT s.session_id, s.vault_id FROM upload_sessions s \
             WHERE s.state IN ('fenced', 'expired') \
               AND s.last_activity < now() - make_interval(secs => $1) \
               AND EXISTS (SELECT 1 FROM segment_attempts a WHERE a.session_id = s.session_id \
                 AND NOT EXISTS (SELECT 1 FROM staging_removed r WHERE r.object_id = a.object_id)) \
             ORDER BY s.last_activity LIMIT $2",
        )
        .bind(old)
        .bind(SESSIONS)
        .fetch_all(&state.db)
        .await
        .map_err(e)?;
        let mut moved = false;
        for r in &rows {
            let vault = Id::from_slice(&r.get::<Vec<u8>, _>(1)).map_err(|x| x.message)?;
            let named = named.entry(vault).or_default();
            moved |= give_up(state, vault, &r.get::<Vec<u8>, _>(0), named).await?;
        }
        if !moved || (rows.len() as i64) < SESSIONS {
            break;
        }
    }
    // An attempt that lost, or that never ended, has no receipt.
    let losers = "FROM segment_attempts a JOIN upload_sessions s ON s.session_id = a.session_id \
         WHERE a.state <> 'won' AND (a.state = 'retired' OR s.state <> 'open') \
           AND s.last_activity < now() - make_interval(secs => $1) \
           AND NOT EXISTS (SELECT 1 FROM receipts c WHERE c.object_id = a.object_id) \
           AND NOT EXISTS (SELECT 1 FROM staging_removed r WHERE r.object_id = a.object_id)";
    let vaults: Vec<Vec<u8>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT s.vault_id {losers}"
    )))
    .bind(old)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    let mut sure = Vec::new();
    for v in vaults {
        let vault = Id::from_slice(&v).map_err(|x| x.message)?;
        let named = named.entry(vault).or_default();
        let mut db = state.db.acquire().await.map_err(e)?;
        named.read_on(&mut db, vault).await?;
        if named.unsure.is_none() {
            sure.push(v);
        }
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO staging_removed (object_id, vault_id, key, removed) \
         SELECT a.object_id, s.vault_id, \
           $2 || encode(s.vault_id, 'hex') || '/' || encode(a.object_id, 'hex'), false \
         {losers} AND s.vault_id = ANY($3) ON CONFLICT DO NOTHING"
    )))
    .bind(old)
    .bind(layout::OBJECTS_PREFIX)
    .bind(&sure)
    .execute(&state.db)
    .await
    .map_err(e)?;
    delete_given_up(state).await
}

/// Gives up the objects of an ended session, unless an accepted revision
/// names its manifest. The lock of the vault keeps commits away meanwhile.
/// False when nothing changed.
async fn give_up(state: &AppState, vault: Id, session: &[u8], named: &mut Named) -> Res<bool> {
    let slot = state.vaults.slot(vault);
    let _held = slot.lock().await;
    let mut tx = state.db.begin().await.map_err(e)?;
    let ended: bool = sqlx::query_scalar(
        "SELECT state IN ('fenced', 'expired') FROM upload_sessions WHERE session_id = $1 FOR UPDATE",
    )
    .bind(session)
    .fetch_one(&mut *tx)
    .await
    .map_err(e)?;
    if !ended {
        return Ok(false);
    }
    named.read_on(&mut tx, vault).await?;
    if named.unsure.is_some() {
        return Ok(false);
    }
    let manifests: Vec<(Vec<u8>, bool)> =
        sqlx::query_as("SELECT digest, visible FROM manifests WHERE session_id = $1")
            .bind(session)
            .fetch_all(&mut *tx)
            .await
            .map_err(e)?;
    if manifests.iter().any(|(d, _)| named.digests.contains(d)) {
        // Its revision becomes visible soon, which marks the session.
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO staging_removed (object_id, vault_id, key, removed) \
         SELECT o.object_id, $2, $3 || encode(o.object_id, 'hex'), false FROM ( \
           SELECT object_id FROM segment_attempts WHERE session_id = $1 \
           UNION SELECT object_id FROM receipts WHERE session_id = $1) o ON CONFLICT DO NOTHING",
    )
    .bind(session)
    .bind(vault.0.as_slice())
    .bind(format!("{}{}/", layout::OBJECTS_PREFIX, vault.hex()))
    .execute(&mut *tx)
    .await
    .map_err(e)?;
    for sql in [
        "UPDATE receipts SET deleted_at = now() WHERE session_id = $1 AND deleted_at IS NULL",
        "DELETE FROM manifests WHERE session_id = $1",
    ] {
        sqlx::query(sql)
            .bind(session)
            .execute(&mut *tx)
            .await
            .map_err(e)?;
    }
    tx.commit().await.map_err(e)?;
    Ok(true)
}

/// Deletes the objects that the database gave up, at every target. What a
/// target does not delete now is left for the next run. The order is random,
/// so that a few objects that cannot be deleted never keep the rest.
async fn delete_given_up(state: &AppState) -> Res<usize> {
    let keys: Vec<String> =
        sqlx::query_scalar("SELECT key FROM staging_removed WHERE NOT removed ORDER BY random()")
            .fetch_all(&state.db)
            .await
            .map_err(e)?;
    // How often each target failed in a row; after three it is left alone.
    let mut failed = vec![0; state.targets.len()];
    let mut problem = None;
    let mut gone = Vec::new();
    for key in &keys {
        state.round("staging");
        let mut everywhere = true;
        for (t, failed) in state.targets.iter().zip(&mut failed) {
            if *failed >= 3 {
                everywhere = false;
                continue;
            }
            let result = match t.stat(key).await {
                Ok(Some(_)) => t.delete_exact_replica(key, None).await,
                Ok(None) => Ok(()),
                Err(x) => Err(x),
            };
            match result {
                Ok(()) => *failed = 0,
                Err(x) => {
                    *failed += 1;
                    everywhere = false;
                    problem.get_or_insert(format!("target {}: {x}", t.target_id()));
                }
            }
        }
        if everywhere {
            gone.push(key.clone());
        }
    }
    sqlx::query("DELETE FROM replicas WHERE key = ANY($1)")
        .bind(&gone)
        .execute(&state.db)
        .await
        .map_err(e)?;
    sqlx::query("UPDATE staging_removed SET removed = true WHERE NOT removed AND key = ANY($1)")
        .bind(&gone)
        .execute(&state.db)
        .await
        .map_err(e)?;
    problem.map_or(Ok(gone.len()), Err)
}

/// Runs the deletion plans whose grace is over.
pub async fn worker(state: SharedState) {
    loop {
        state.begin_round("plans");
        if let Err(x) = run_plans(&state).await {
            tracing::warn!("deletion plans: {x}");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Runs the staging cleanup.
pub async fn staging_worker(state: SharedState) {
    let every = Duration::from_secs(state.limits.staging_cleanup_seconds.max(1));
    loop {
        state.begin_round("staging");
        if let Err(x) = clean_staging(&state).await {
            tracing::warn!("staging cleanup: {x}");
        }
        if let Err(x) = crate::accounts::finish_closures(&state).await {
            tracing::warn!("closed accounts: {x}");
        }
        if let Err(x) = crate::accounts::delete_closed(&state).await {
            tracing::warn!("what closed accounts left: {x}");
        }
        tokio::time::sleep(every).await;
    }
}
