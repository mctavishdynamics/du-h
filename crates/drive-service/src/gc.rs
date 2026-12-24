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
//! - a manifest of such a revision or snapshot that cannot be found, or
//!   whose objects cannot be resolved, makes the plan stale too: nobody
//!   knows what it references;
//! - a target that does not cover the plan's revision yet, or a revision
//!   that is not visible yet, makes the plan wait.
//!
//! Before each deletion the executor looks at the head of the vault again,
//! under the lock that commits take, and revalidates the plan when a
//! revision or a snapshot arrived since.
//!
//! Failed staging attempts are removed separately, after the abandoned
//! staging period and a fresh check that no accepted revision names them.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use axum::body::Bytes as BodyBytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::Json;
use drive_archive::model::{caps, Manifest, OpenedManifest, Revision, Snapshot};
use drive_archive::{layout, Digest, Id};
use drive_protocol as wire;
use drive_protocol::plan::DeletionPlan;
use sqlx::Row;

use crate::problem::{Problem, Result};
use crate::replicate::{read_source, Item};
use crate::storage::StorageError;
use crate::vaults::{authorize, index_of, lock};
use crate::{fault, parse_id, path_and_query, AppState, SharedState};

type Res<T> = std::result::Result<T, String>;

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

/// The objects that the manifests with these digests list, each with one
/// manifest that lists it. The inner error says why the objects of a
/// manifest are not known for certain.
async fn objects_of(
    state: &AppState,
    vault: Id,
    manifests: &BTreeMap<Digest, String>,
) -> Res<std::result::Result<BTreeMap<Id, Digest>, String>> {
    let mut out = BTreeMap::new();
    let all: Vec<&Digest> = manifests.keys().collect();
    // Manifests are large; a few at a time are in memory.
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
                    manifests[&digest],
                    digest.short()
                )
            };
            let mut receipts = BTreeSet::new();
            for o in r.get::<Vec<Vec<u8>>, _>(4) {
                receipts.insert(Id::from_slice(&o).map_err(|x| x.message)?);
            }
            // The signed record says what it references; the index is used
            // only where no target gives the record.
            let listed = match read_manifest(state, &digest, r.get(1), r.get(2)).await {
                Some(m) => m.manifest.segments.iter().map(|s| s.object_id).collect(),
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
            return Ok(Err(format!(
                "{} references manifest {}, which the database does not know",
                manifests[d],
                d.short()
            )));
        }
    }
    Ok(Ok(out))
}

/// The signed manifest from the copy in the database or from the first
/// target that has its exact bytes.
async fn read_manifest(
    state: &AppState,
    digest: &Digest,
    key: String,
    kept: Option<Vec<u8>>,
) -> Option<OpenedManifest> {
    if let Some(b) = kept.filter(|b| Digest::of(b) == *digest) {
        return Manifest::open(&b).ok();
    }
    let item = Item {
        key,
        length: None,
        digest: *digest,
    };
    let bytes = read_source(state, "", &item).await.ok()?;
    Manifest::open(&bytes).ok()
}

/// The manifests that the revisions from `from`, and the snapshots at or
/// after `snapshots_from`, reference, each with the first record that names
/// it. The inner error names a record that does not open.
async fn references(
    state: &AppState,
    vault: Id,
    from: i64,
    snapshots_from: i64,
) -> Res<std::result::Result<BTreeMap<Digest, String>, String>> {
    let mut out: BTreeMap<Digest, String> = BTreeMap::new();
    let rows = sqlx::query(
        "SELECT number, bytes FROM revisions WHERE vault_id = $1 AND number >= $2 ORDER BY number",
    )
    .bind(vault.0.as_slice())
    .bind(from)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    for r in rows {
        let by = format!("revision {}", r.get::<i64, _>(0));
        let Ok(opened) = Revision::open(&r.get::<Vec<u8>, _>(1)) else {
            return Ok(Err(format!("{by} does not open")));
        };
        for d in opened.revision.manifest_digests {
            out.entry(d).or_insert_with(|| by.clone());
        }
    }
    let rows = sqlx::query(
        "SELECT number, bytes FROM extra_records WHERE vault_id = $1 AND kind = 'snapshot' \
         AND number >= $2 ORDER BY number",
    )
    .bind(vault.0.as_slice())
    .bind(snapshots_from)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    for r in rows {
        let by = format!("the snapshot of revision {}", r.get::<i64, _>(0));
        let Ok(opened) = Snapshot::open(&r.get::<Vec<u8>, _>(1)) else {
            return Ok(Err(format!("{by} does not open")));
        };
        for d in opened.snapshot.manifest_digests {
            out.entry(d).or_insert_with(|| by.clone());
        }
    }
    Ok(Ok(out))
}

/// The report of a plan of a vault whose references are not certain: it
/// keeps everything.
fn uncertain(plan: &DeletionPlan, why: String) -> wire::PlanReport {
    let why = format!("{why}, so what it needs is not certain");
    wire::PlanReport {
        keep: plan
            .locators
            .iter()
            .map(|l| wire::LocatorEntry {
                target_id: l.target_id.clone(),
                key: l.key.clone(),
                length: l.length,
                reason: Some(why.clone()),
            })
            .collect(),
        stale: Some(why),
        ..Default::default()
    }
}

/// What deleting the plan's locators would do now.
pub async fn validate(state: &AppState, plan: &DeletionPlan) -> Res<wire::PlanReport> {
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
    for t in state.targets.iter().skip(1) {
        let covered: i64 = sqlx::query_scalar(
            "SELECT coalesce((SELECT covered FROM replica_progress WHERE vault_id = $1 AND target_id = $2), 0)",
        )
        .bind(vault.0.as_slice())
        .bind(t.target_id())
        .fetch_one(&state.db)
        .await
        .map_err(e)?;
        if covered < plan.number as i64 && report.waiting.is_none() {
            report.waiting = Some(format!(
                "target {} covers revision {covered}, before the plan's revision {}",
                t.target_id(),
                plan.number
            ));
        }
    }
    // What revisions after the plan, and snapshots at or after it, still
    // reference.
    let number = plan.number as i64;
    let later = match references(state, vault, number + 1, number).await? {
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
        let Some(object) = l
            .key
            .strip_prefix(&prefix)
            .and_then(|o| Id::parse_hex(o).ok())
        else {
            report
                .keep
                .push(entry(Some("not an object of this vault".into())));
            continue;
        };
        let stored = sqlx::query(
            "SELECT length, digest FROM receipts c JOIN upload_sessions s ON s.session_id = c.session_id \
             WHERE s.vault_id = $1 AND c.object_id = $2",
        )
        .bind(vault.0.as_slice())
        .bind(object.0.as_slice())
        .fetch_optional(&state.db)
        .await
        .map_err(e)?;
        match stored {
            Some(r)
                if r.get::<i64, _>(0) as u64 == l.length
                    && r.get::<Vec<u8>, _>(1) == l.digest.0 => {}
            _ => {
                report.keep.push(entry(Some(
                    "not a stored object with this length and digest".into(),
                )));
                continue;
            }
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
    let report = validate(&state, &plan).await.map_err(Problem::internal)?;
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
    let info = plan_info(&state, plan.plan_id).await?;
    Ok((StatusCode::CREATED, Json(info)))
}

async fn plan_info(state: &AppState, plan: Id) -> Result<wire::PlanInfo> {
    let r = sqlx::query(
        "SELECT plan_id, number, state, reason, extract(epoch from execute_after)::bigint, report, deleted \
         FROM deletion_plans WHERE plan_id = $1",
    )
    .bind(plan.0.as_slice())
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
    Ok(Json(plan_info(&state, plan).await?))
}

// -- execution ---------------------------------------------------------------------

/// What a validation depends on: the latest revision, whether it is visible,
/// and the count of snapshots. Revisions become visible in order, so none is
/// unsettled when the latest is visible.
type Marker = (i64, bool, i64);

async fn marker(db: impl sqlx::PgExecutor<'_>, vault: Id) -> Res<Marker> {
    let row = sqlx::query(
        "SELECT number, state = 'visible', (SELECT count(*) FROM extra_records \
           WHERE vault_id = $1 AND kind = 'snapshot') \
         FROM revisions WHERE vault_id = $1 ORDER BY number DESC LIMIT 1",
    )
    .bind(vault.0.as_slice())
    .fetch_one(db)
    .await
    .map_err(e)?;
    Ok((row.get(0), row.get(1), row.get(2)))
}

/// Validates a plan; the marker is from before, so that what arrives in the
/// meantime shows.
async fn validated(state: &AppState, plan: &DeletionPlan) -> Res<(Marker, wire::PlanReport)> {
    let at = marker(&state.db, plan.vault_id).await?;
    Ok((at, validate(state, plan).await?))
}

/// How long a plan at work waits for a revision that is being published,
/// before it goes back to the queue.
const SETTLE: Duration = Duration::from_secs(10);

/// What one step of a plan ended with.
enum Step {
    Done,
    /// The head moved since the plan was validated.
    Moved,
    /// A stale plan halts the vault.
    Halted,
}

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
        if run_plan(state, &plan_id, &plan, row.get(2)).await? {
            done += 1;
        }
    }
}

/// Runs one plan that this executor holds. False when it did not finish: it
/// is then stale, or back in the queue.
async fn run_plan(state: &AppState, plan_id: &[u8], plan: &DeletionPlan, epoch: i64) -> Res<bool> {
    let (mut at, mut report) = validated(state, plan).await?;
    let mut deleted: BTreeSet<(String, String)> = BTreeSet::new();
    loop {
        // A revision that arrived during the work is visible in a moment.
        let end = tokio::time::Instant::now() + SETTLE;
        while !at.1 && !deleted.is_empty() && tokio::time::Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(100)).await;
            (at, report) = validated(state, plan).await?;
        }
        let count = deleted.len() as i64;
        if let Some(why) = &report.stale {
            tracing::warn!("deletion plan {} is stale: {why}", hex::encode(plan_id));
            finish(state, plan_id, epoch, "stale", &report, count).await?;
            return Ok(false);
        }
        if report.waiting.is_some() {
            requeue(state, plan_id, epoch, &report, count).await?;
            return Ok(false);
        }
        let next = report
            .delete
            .iter()
            .find(|l| !deleted.contains(&(l.target_id.clone(), l.key.clone())));
        let Some(l) = next else {
            finish(state, plan_id, epoch, "done", &report, count).await?;
            return Ok(true);
        };
        match delete_one(state, plan_id, plan.vault_id, epoch, at, l).await? {
            Step::Done => {
                deleted.insert((l.target_id.clone(), l.key.clone()));
                fault::point("after-delete");
            }
            Step::Moved => (at, report) = validated(state, plan).await?,
            Step::Halted => {
                requeue(state, plan_id, epoch, &report, count).await?;
                return Ok(false);
            }
        }
    }
}

/// Deletes one replica, unless something changed since the plan was
/// validated at `at`. The vault stays locked from the look at its head to
/// the end of the deletion: a commit or a snapshot is accepted before the
/// look or after the deletion, never between them.
async fn delete_one(
    state: &AppState,
    plan_id: &[u8],
    vault: Id,
    epoch: i64,
    at: Marker,
    l: &wire::LocatorEntry,
) -> Res<Step> {
    let mut tx = state.db.begin().await.map_err(e)?;
    lock(&mut tx, vault).await.map_err(e)?;
    // The lease epoch fences a stale executor before each deletion.
    let mine = sqlx::query(
        "UPDATE deletion_plans SET lease_until = now() + interval '10 minutes' \
         WHERE plan_id = $1 AND lease_epoch = $2 AND state = 'executing'",
    )
    .bind(plan_id)
    .bind(epoch)
    .execute(&mut *tx)
    .await
    .map_err(e)?
    .rows_affected();
    if mine == 0 {
        return Err("another executor took over the plan".into());
    }
    let halted: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM deletion_plans WHERE vault_id = $1 AND state = 'stale'",
    )
    .bind(vault.0.as_slice())
    .fetch_one(&mut *tx)
    .await
    .map_err(e)?;
    if halted > 0 {
        return Ok(Step::Halted);
    }
    if marker(&mut *tx, vault).await? != at {
        return Ok(Step::Moved);
    }
    let target = state
        .targets
        .iter()
        .find(|t| t.target_id() == l.target_id)
        .ok_or_else(|| format!("no target {}", l.target_id))?;
    let result = match target.stat(&l.key).await {
        Ok(None) => "absent".to_string(),
        Ok(Some(_)) => match target.delete_exact_replica(&l.key, None).await {
            Ok(()) => "deleted".to_string(),
            Err(StorageError::Failed(m)) | Err(StorageError::Conflict(m)) => {
                format!("failed: {m}")
            }
            Err(StorageError::InvalidRange) => "failed".to_string(),
        },
        Err(x) => format!("failed: {x}"),
    };
    sqlx::query(
        "INSERT INTO deletion_log (plan_id, vault_id, target_id, key, result) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(plan_id)
    .bind(vault.0.as_slice())
    .bind(&l.target_id)
    .bind(&l.key)
    .bind(&result)
    .execute(&mut *tx)
    .await
    .map_err(e)?;
    let failed = result.starts_with("failed");
    if !failed {
        sqlx::query("DELETE FROM replicas WHERE target_id = $1 AND key = $2")
            .bind(&l.target_id)
            .bind(&l.key)
            .execute(&mut *tx)
            .await
            .map_err(e)?;
    }
    tx.commit().await.map_err(e)?;
    if failed {
        return Err(format!(
            "deletion of {} at {}: {result}",
            l.key, l.target_id
        ));
    }
    Ok(Step::Done)
}

/// Puts a plan back into the queue for a while.
async fn requeue(
    state: &AppState,
    plan_id: &[u8],
    epoch: i64,
    report: &wire::PlanReport,
    deleted: i64,
) -> Res<()> {
    sqlx::query(
        "UPDATE deletion_plans SET state = 'pending', report = $3, deleted = greatest(deleted, $4), \
         not_before = now() + interval '30 seconds' WHERE plan_id = $1 AND lease_epoch = $2",
    )
    .bind(plan_id)
    .bind(epoch)
    .bind(serde_json::to_value(report).map_err(e)?)
    .bind(deleted)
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
        // A run that starts over counts what the run before deleted again.
        "UPDATE deletion_plans SET state = $3, report = $4, deleted = greatest(deleted, $5), \
         finished_at = now() \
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

/// Removes failed staging attempts: objects of sessions that ended without
/// a commit, or attempts that lost to another, after the abandoned staging
/// period, when no accepted revision names a manifest of that session.
pub async fn clean_staging(state: &AppState) -> Res<usize> {
    let rows = sqlx::query(
        "SELECT s.session_id, s.vault_id, a.object_id, a.length, a.digest, \
           (a.state = 'retired') AS lost FROM segment_attempts a \
         JOIN upload_sessions s ON s.session_id = a.session_id \
         WHERE s.last_activity < now() - make_interval(secs => $1) \
           AND (a.state = 'retired' OR s.state <> 'open') \
           AND NOT EXISTS (SELECT 1 FROM staging_removed r WHERE r.object_id = a.object_id) \
         LIMIT 1000",
    )
    .bind(state.limits.abandoned_staging_seconds as f64)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    let mut removed = 0;
    let mut vaults: BTreeMap<Id, Named> = BTreeMap::new();
    for r in rows {
        let session: Vec<u8> = r.get(0);
        let vault = Id::from_slice(&r.get::<Vec<u8>, _>(1)).map_err(|x| x.message)?;
        let object = Id::from_slice(&r.get::<Vec<u8>, _>(2)).map_err(|x| x.message)?;
        let lost: bool = r.get(5);
        if let std::collections::btree_map::Entry::Vacant(v) = vaults.entry(vault) {
            let at = marker(&state.db, vault).await?;
            v.insert(Named::of(state, vault, at).await?);
        }
        // Most rows are committed data, which stays without a lock.
        if vaults[&vault].keeps(&session, lost) {
            continue;
        }
        let mut tx = state.db.begin().await.map_err(e)?;
        lock(&mut tx, vault).await.map_err(e)?;
        // What the accepted records name counts as long as none was added.
        let at = marker(&mut *tx, vault).await?;
        if vaults[&vault].at != at {
            vaults.insert(vault, Named::of(state, vault, at).await?);
            if vaults[&vault].keeps(&session, lost) {
                continue;
            }
        }
        // A lost attempt's object is never in a receipt; check again.
        let in_receipt: i64 =
            sqlx::query_scalar("SELECT count(*) FROM receipts WHERE object_id = $1")
                .bind(object.0.as_slice())
                .fetch_one(&mut *tx)
                .await
                .map_err(e)?;
        if lost && in_receipt > 0 {
            continue;
        }
        let key = layout::object_key(&vault, &object);
        for t in &state.targets {
            if let Ok(Some(_)) = t.stat(&key).await {
                t.delete_exact_replica(&key, None)
                    .await
                    .map_err(|x| format!("staging {key} at {}: {x}", t.target_id()))?;
            }
        }
        sqlx::query("INSERT INTO staging_removed (object_id, vault_id, key) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(object.0.as_slice())
            .bind(vault.0.as_slice())
            .bind(&key)
            .execute(&mut *tx)
            .await
            .map_err(e)?;
        tx.commit().await.map_err(e)?;
        removed += 1;
    }
    Ok(removed)
}

/// The upload sessions whose manifests the accepted records of a vault
/// name, or why they are not known for certain.
struct Named {
    at: Marker,
    sessions: std::result::Result<BTreeSet<Vec<u8>>, String>,
}

impl Named {
    async fn of(state: &AppState, vault: Id, at: Marker) -> Res<Self> {
        let sessions = named_sessions(state, vault).await?;
        if let Err(why) = &sessions {
            tracing::warn!("the staging of vault {vault} stays: {why}");
        }
        Ok(Self { at, sessions })
    }

    /// True when an attempt of the session stays. A winning attempt of a
    /// session whose manifest an accepted record names is committed data,
    /// never staging.
    fn keeps(&self, session: &Vec<u8>, lost: bool) -> bool {
        match &self.sessions {
            Ok(named) => !lost && named.contains(session),
            Err(_) => true,
        }
    }
}

async fn named_sessions(
    state: &AppState,
    vault: Id,
) -> Res<std::result::Result<BTreeSet<Vec<u8>>, String>> {
    let named = match references(state, vault, 1, 1).await? {
        Ok(n) => n,
        Err(why) => return Ok(Err(why)),
    };
    let digests: Vec<Vec<u8>> = named.keys().map(|d| d.0.to_vec()).collect();
    let rows = sqlx::query(
        "SELECT digest, session_id FROM manifests WHERE vault_id = $1 AND digest = ANY($2)",
    )
    .bind(vault.0.as_slice())
    .bind(&digests)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    let mut sessions = BTreeSet::new();
    let mut found = BTreeSet::new();
    for r in rows {
        found.insert(r.get::<Vec<u8>, _>(0));
        sessions.insert(r.get::<Vec<u8>, _>(1));
    }
    if let Some((d, by)) = named.iter().find(|(d, _)| !found.contains(d.0.as_slice())) {
        return Ok(Err(format!(
            "{by} references manifest {}, which the database does not know",
            d.short()
        )));
    }
    Ok(Ok(sessions))
}

pub async fn worker(state: SharedState) {
    loop {
        if let Err(x) = run_plans(&state).await {
            tracing::warn!("deletion plans: {x}");
        }
        if let Err(x) = clean_staging(&state).await {
            tracing::warn!("staging cleanup: {x}");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}
