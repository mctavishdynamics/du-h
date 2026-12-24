//! The check of a whole target: every object and record that the database
//! knows is read there and compared with its digest. What is missing or
//! damaged is written again from a target that has the right bytes. The
//! service checks every target in turn, and `drive-service check-target`
//! does it at once, for example before that target becomes the primary.

use std::sync::Arc;
use std::time::Duration;

use drive_archive::{layout, Digest, Id};
use sqlx::Row;
use tokio::task::JoinSet;

use crate::replicate::{read_source, Item, RECORD_LIMIT};
use crate::storage::{verify_read_back, StorageAdapter, StorageError};
use crate::{AppState, SharedState};

type Res<T> = std::result::Result<T, String>;

pub(crate) const EVERY_DAYS: f64 = 7.0;
/// Each item is in memory, whole, up to twice.
const AT_ONCE: usize = 4;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub checked: u64,
    /// Written because it was not there.
    pub copied: u64,
    /// Those of them that had been there before.
    pub vanished: u64,
    /// Written again because the bytes were wrong.
    pub repaired: u64,
    /// Deleted because a finished deletion plan covers it.
    pub purged: u64,
    /// No target has the right bytes.
    pub lost: Vec<String>,
    /// Missing everywhere since the database was restored: files that were
    /// deleted on purpose after the backup, or a loss. A plan tells.
    pub unexplained: Vec<String>,
    /// The check could neither read nor repair these now.
    pub unreadable: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Object,
    Record,
    Derivative,
}

enum Found {
    Good,
    Copied,
    /// It was there before, and is again.
    Returned,
    Repaired,
    Lost,
    /// Missing everywhere, and the log of its deletion can be lost.
    Unexplained,
    /// Damaged or gone at a target that is not written any more; another one
    /// has it.
    Dropped,
    /// It was deleted meanwhile.
    Unwanted,
    /// A finished deletion plan covers it, and this target still had it.
    Purged,
}

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

/// Everything that belongs on a target. A target other than the primary has
/// the revisions that it covers and no later one, since a revision record
/// there promises its objects. The database names a new vault and a new
/// signed record before they are stored, so those that can still be on
/// their way are left out: they are not lost.
async fn items(state: &AppState, at: usize) -> Res<Vec<(Id, Kind, Item)>> {
    let (target, primary) = (state.targets[at].target_id(), at == 0);
    let mut out = Vec::new();
    let rows = sqlx::query(
        "SELECT s.vault_id, c.object_id, c.length, c.digest FROM receipts c \
         JOIN upload_sessions s ON s.session_id = c.session_id \
         WHERE NOT EXISTS (SELECT 1 FROM staging_removed r WHERE r.object_id = c.object_id) \
           AND (NOT $1 OR c.deleted_at IS NOT NULL OR EXISTS (SELECT 1 FROM replicas x \
             WHERE x.target_id = $2 \
               AND x.key = $3 || encode(s.vault_id, 'hex') || '/' || encode(c.object_id, 'hex')))",
    )
    // Where objects are spread, those belong here that were put here.
    .bind(state.partial(at))
    .bind(target)
    .bind(layout::OBJECTS_PREFIX)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    for r in rows {
        let vault = Id::from_slice(&r.get::<Vec<u8>, _>(0)).map_err(e)?;
        let object = Id::from_slice(&r.get::<Vec<u8>, _>(1)).map_err(e)?;
        out.push((
            vault,
            Kind::Object,
            Item {
                key: layout::object_key(&vault, &object),
                length: Some(r.get::<i64, _>(2) as u64),
                digest: Digest::from_slice(&r.get::<Vec<u8>, _>(3)).map_err(e)?,
            },
        ));
    }
    let rows = sqlx::query(
        "WITH upto AS (SELECT v.vault_id, CASE WHEN $2 THEN 9223372036854775807 ELSE \
           coalesce((SELECT covered FROM replica_progress p \
             WHERE p.vault_id = v.vault_id AND p.target_id = $1), 0) END AS n FROM vaults v) \
         SELECT vault_id, record_key, digest, false FROM manifests \
         UNION ALL SELECT vault_id, record_key, digest, true FROM sidecars \
         UNION ALL SELECT r.vault_id, r.record_key, r.digest, false FROM revisions r \
           JOIN upto u ON u.vault_id = r.vault_id WHERE r.state = 'visible' AND r.number <= u.n \
         UNION ALL SELECT vault_id, record_key, digest, false FROM abandoned_revisions WHERE $2 \
         UNION ALL SELECT x.vault_id, x.record_key, x.digest, false FROM extra_records x \
           JOIN upto u ON u.vault_id = x.vault_id WHERE x.number <= u.n \
           AND x.stored_at < now() - interval '10 minutes'",
    )
    .bind(target)
    .bind(primary)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    for r in rows {
        out.push((
            Id::from_slice(&r.get::<Vec<u8>, _>(0)).map_err(e)?,
            if r.get(3) {
                Kind::Derivative
            } else {
                Kind::Record
            },
            Item {
                key: r.get(1),
                length: None,
                digest: Digest::from_slice(&r.get::<Vec<u8>, _>(2)).map_err(e)?,
            },
        ));
    }
    let rows = sqlx::query(
        "SELECT v.vault_id, v.bootstrap_digest FROM vaults v WHERE EXISTS (SELECT 1 FROM revisions r \
         WHERE r.vault_id = v.vault_id AND r.number = 1 AND r.state = 'visible')",
    )
        .fetch_all(&state.db)
        .await
        .map_err(e)?;
    for r in rows {
        let vault = Id::from_slice(&r.get::<Vec<u8>, _>(0)).map_err(e)?;
        out.push((
            vault,
            Kind::Record,
            Item {
                key: layout::bootstrap_key(&vault),
                length: None,
                digest: Digest::from_slice(&r.get::<Vec<u8>, _>(1)).map_err(e)?,
            },
        ));
    }
    Ok(out)
}

/// True when an object that no target has can have been purged between the
/// backup and the restore of the database: this target was not checked since,
/// or an earlier check after the restore found the same.
async fn unexplained(state: &AppState, target: &str, vault: Id, key: &str) -> Res<bool> {
    let object = key.rsplit('/').next().and_then(|o| hex::decode(o).ok());
    let yes: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM unexplained_objects WHERE key = $1) OR EXISTS ( \
           SELECT 1 FROM service_state s JOIN receipts c ON c.object_id = $2 \
           WHERE s.name = 'restored' AND c.verified_at < s.value::timestamptz \
             AND NOT EXISTS (SELECT 1 FROM target_checks t \
               WHERE t.target_id = $3 AND t.finished_at > s.value::timestamptz))",
    )
    .bind(key)
    .bind(object.unwrap_or_default())
    .bind(target)
    .fetch_one(&state.db)
    .await
    .map_err(e)?;
    if yes {
        sqlx::query(
            "INSERT INTO unexplained_objects (key, vault_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(key)
        .bind(vault.0.as_slice())
        .execute(&state.db)
        .await
        .map_err(e)?;
    }
    Ok(yes)
}

/// False for what a plan, the cleanup or a purge deleted. It waits for a
/// plan that is at work, which logs a deletion only after doing it.
async fn wanted(state: &AppState, vault: Id, kind: Kind, item: &Item) -> Res<bool> {
    if kind == Kind::Record {
        return Ok(true);
    }
    if kind == Kind::Derivative {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM sidecars WHERE record_key = $1")
            .bind(&item.key)
            .fetch_one(&state.db)
            .await
            .map_err(e)?;
        return Ok(n > 0);
    }
    loop {
        let busy: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM deletion_plans WHERE vault_id = $1 AND state = 'executing' \
             AND lease_until > now()",
        )
        .bind(vault.0.as_slice())
        .fetch_one(&state.db)
        .await
        .map_err(e)?;
        if busy == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let removed: i64 = sqlx::query_scalar("SELECT count(*) FROM staging_removed WHERE key = $1")
        .bind(&item.key)
        .fetch_one(&state.db)
        .await
        .map_err(e)?;
    Ok(removed == 0 && !crate::gc::deleted_by_plan(state, &item.key).await?)
}

/// The same for an object by its key.
pub(crate) async fn object_wanted(state: &AppState, vault: Id, key: &str) -> Res<bool> {
    let item = Item {
        key: key.into(),
        length: None,
        digest: Digest::of(&[]),
    };
    wanted(state, vault, Kind::Object, &item).await
}

/// True when a plan that ran to its end deleted the object. A target that
/// was not configured then can still have it.
async fn purged(state: &AppState, key: &str) -> Res<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM deletion_log d JOIN deletion_plans p ON p.plan_id = d.plan_id \
         WHERE d.key = $1 AND d.result IN ('deleted', 'absent') AND p.state = 'done')",
    )
    .bind(key)
    .fetch_one(&state.db)
    .await
    .map_err(e)
}

async fn check_item(
    state: &AppState,
    target: &dyn StorageAdapter,
    vault: Id,
    kind: Kind,
    item: &Item,
    writes: bool,
) -> Res<Found> {
    let tid = target.target_id();
    let at = |x: StorageError| format!("target {tid}: {}: {x}", item.key);
    if kind == Kind::Object && purged(state, &item.key).await? {
        if target.stat(&item.key).await.map_err(at)?.is_none() {
            return Ok(Found::Unwanted);
        }
        target
            .delete_exact_replica(&item.key, None)
            .await
            .map_err(at)?;
        sqlx::query(
            "INSERT INTO deletion_log (plan_id, vault_id, target_id, key, result) \
             SELECT plan_id, vault_id, $2, key, 'deleted' FROM deletion_log WHERE key = $1 LIMIT 1",
        )
        .bind(&item.key)
        .bind(tid)
        .execute(&state.db)
        .await
        .map_err(e)?;
        sqlx::query("DELETE FROM replicas WHERE target_id = $1 AND key = $2")
            .bind(tid)
            .bind(&item.key)
            .execute(&state.db)
            .await
            .map_err(e)?;
        return Ok(Found::Purged);
    }
    let there = match target
        .read(&item.key, item.length.unwrap_or(RECORD_LIMIT))
        .await
    {
        Ok(Some(b)) if Digest::of(&b) == item.digest => {
            if kind == Kind::Derivative {
                // An older service did not keep the size.
                sqlx::query(
                    "UPDATE sidecars SET length = $2 WHERE record_key = $1 AND length IS NULL",
                )
                .bind(&item.key)
                .bind(b.len() as i64)
                .execute(&state.db)
                .await
                .map_err(e)?;
            }
            crate::replicate::record(state, tid, vault, &item.key, b.len() as u64, &item.digest)
                .await?;
            return Ok(Found::Good);
        }
        // Other bytes, more of them than the object has, or a bad sector.
        Ok(Some(_)) | Err(StorageError::Conflict(_) | StorageError::Damaged(_)) => true,
        Ok(None) => false,
        Err(x) => return Err(at(x)),
    };
    if !wanted(state, vault, kind, item).await? {
        return Ok(Found::Unwanted);
    }
    if !writes {
        // A target that goes away or takes nothing is not repaired. Its copy
        // does not count any more, and the others have theirs.
        let known = crate::replicate::recorded(state, tid, &item.key).await?;
        let elsewhere = read_source(state, tid, item).await.is_ok();
        if elsewhere {
            sqlx::query("DELETE FROM replicas WHERE target_id = $1 AND key = $2")
                .bind(tid)
                .bind(&item.key)
                .execute(&state.db)
                .await
                .map_err(e)?;
        }
        return match (elsewhere, known || there) {
            (true, false) => Ok(Found::Unwanted),
            (true, true) => Ok(Found::Dropped),
            (false, true) => Ok(Found::Lost),
            // It never had this, and the check of another target tells.
            (false, false) => Ok(Found::Unwanted),
        };
    }
    let Ok(bytes) = read_source(state, tid, item).await else {
        // A target that is away may have it: that is no loss.
        for t in state.targets.iter().filter(|t| t.target_id() != tid) {
            match t.read(&item.key, item.length.unwrap_or(RECORD_LIMIT)).await {
                Ok(_) | Err(StorageError::Conflict(_) | StorageError::Damaged(_)) => {}
                Err(x) => return Err(format!("target {}: {}: {x}", t.target_id(), item.key)),
            }
        }
        // A purge may have been faster than the search.
        return Ok(if !wanted(state, vault, kind, item).await? {
            Found::Unwanted
        } else if !there
            && kind == Kind::Object
            && unexplained(state, tid, vault, &item.key).await?
        {
            Found::Unexplained
        } else {
            Found::Lost
        });
    };
    let length = bytes.len() as u64;
    if there {
        target.replace_damaged(&item.key, bytes).await.map_err(at)?;
    } else {
        target.write_new(&item.key, bytes).await.map_err(at)?;
    }
    if !verify_read_back(target, &item.key, length, &item.digest)
        .await
        .map_err(at)?
    {
        return Err(format!("target {tid}: {} did not read back", item.key));
    }
    // Never bring back what was deleted while this ran.
    if !wanted(state, vault, kind, item).await? {
        target
            .delete_exact_replica(&item.key, None)
            .await
            .map_err(at)?;
        return Ok(Found::Unwanted);
    }
    // Everything that the database knows was on the primary once.
    let primary = tid == state.primary().target_id();
    let before = primary || crate::replicate::recorded(state, tid, &item.key).await?;
    crate::replicate::record(state, tid, vault, &item.key, length, &item.digest).await?;
    Ok(if there {
        Found::Repaired
    } else if before {
        Found::Returned
    } else {
        Found::Copied
    })
}

/// Checks one target and repairs it. An item that fails is noted and the
/// rest goes on. It ends with an error when the target itself does not
/// answer; what was done until then stays done.
pub async fn check_target(state: &SharedState, id: &str) -> Res<Report> {
    let at = state
        .targets
        .iter()
        .position(|t| t.target_id() == id)
        .ok_or_else(|| format!("the configuration names no target {id}"))?;
    let target = state.targets[at].clone();
    let mut report = Report::default();
    let writes = state.takes(at);
    let started: String = sqlx::query_scalar("SELECT now()::text")
        .fetch_one(&state.db)
        .await
        .map_err(e)?;
    let mut left = items(state, at).await?.into_iter();
    let mut running = JoinSet::new();
    loop {
        while running.len() < AT_ONCE {
            let Some((vault, kind, item)) = left.next() else {
                break;
            };
            let (state, target): (SharedState, Arc<dyn StorageAdapter>) =
                (state.clone(), target.clone());
            running.spawn(async move {
                let found = check_item(&state, target.as_ref(), vault, kind, &item, writes).await;
                (item.key, found)
            });
        }
        let Some(done) = running.join_next().await else {
            break;
        };
        let (key, found) = done.map_err(e)?;
        report.checked += 1;
        state.round("check");
        let found = match found {
            Ok(f) => f,
            Err(why) => {
                target
                    .probe()
                    .await
                    .map_err(|x| format!("target {id}: {x}"))?;
                tracing::error!("target {id}: {why}");
                report.unreadable.push(key);
                continue;
            }
        };
        match found {
            Found::Good => {}
            Found::Copied => report.copied += 1,
            Found::Returned => {
                tracing::warn!("target {id}: {key} had vanished and is back");
                report.copied += 1;
                report.vanished += 1;
            }
            Found::Repaired => {
                tracing::warn!("target {id}: {key} was damaged and is repaired");
                report.repaired += 1;
            }
            Found::Lost => {
                tracing::error!("target {id}: {key} is missing or damaged, and no target has it");
                report.lost.push(key);
            }
            Found::Unexplained => {
                tracing::warn!(
                    "target {id}: {key} is missing everywhere since the database was restored"
                );
                report.unexplained.push(key);
            }
            Found::Dropped => {
                tracing::warn!("target {id}: {key} is damaged or gone; another target has it");
            }
            Found::Unwanted => report.checked -= 1,
            Found::Purged => {
                report.checked -= 1;
                report.purged += 1;
            }
        }
    }
    sqlx::query(
        "INSERT INTO target_checks (target_id, checked, copied, repaired, lost, unreadable, \
         vanished, started_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8::timestamptz) \
         ON CONFLICT (target_id) DO UPDATE SET started_at = excluded.started_at, \
         finished_at = now(), checked = $2, copied = $3, repaired = $4, lost = $5, unreadable = $6, \
         vanished = $7",
    )
    .bind(id)
    .bind(report.checked as i64)
    .bind(report.copied as i64)
    .bind(report.repaired as i64)
    .bind(report.lost.len() as i64)
    .bind(report.unreadable.len() as i64)
    .bind(report.vanished as i64)
    .bind(&started)
    .execute(&state.db)
    .await
    .map_err(e)?;
    Ok(report)
}

/// True when a target that had objects shows none of them: a disk that is
/// not mounted, or an emptied bucket. Filling it without a word would hide
/// that, or write below the mount point.
async fn emptied(state: &AppState, at: usize, known: bool) -> Res<bool> {
    if at > 0 && !known {
        return Ok(false);
    }
    let vaults: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT DISTINCT vault_id FROM manifests WHERE visible")
            .fetch_all(&state.db)
            .await
            .map_err(e)?;
    for v in &vaults {
        let vault = Id::from_slice(v).map_err(e)?;
        let folder = layout::bootstrap_key(&vault);
        if state.targets[at].stat(&folder).await.map_err(e)?.is_some() {
            return Ok(false);
        }
    }
    Ok(!vaults.is_empty())
}

/// Checks the targets that are due. The problem of one target never keeps
/// another from its check; the first is returned at the end.
async fn round(state: &SharedState) -> Res<()> {
    let mut problem = None;
    for at in 0..state.targets.len() {
        if let Err(x) = check_if_due(state, at).await {
            tracing::warn!("check of the targets: {x}");
            problem.get_or_insert(x);
        }
    }
    problem.map_or(Ok(()), Err)
}

async fn check_if_due(state: &SharedState, at: usize) -> Res<()> {
    let id = state.targets[at].target_id();
    // What could not be read gets another try the next day.
    // After a restore of the database it is due at once, and also when
    // another target is about to go: the copies that stay are read then.
    let last: Option<(f64, bool, bool)> = sqlx::query_as(
        "SELECT extract(epoch FROM now() - finished_at)::float8 / 86400, unreadable > 0, \
           EXISTS (SELECT 1 FROM service_state s WHERE s.name = 'restored' \
             AND s.value::timestamptz > finished_at) OR $2 AND EXISTS (SELECT 1 FROM service_state s \
             WHERE s.name LIKE 'drain-ready:%' AND s.value::timestamptz > coalesce(started_at, '-infinity')) \
         FROM target_checks WHERE target_id = $1 AND checked > 0",
    )
    .bind(id)
    .bind(state.counts(at))
    .fetch_optional(&state.db)
    .await
    .map_err(e)?;
    if last.is_some_and(|(age, again, restored)| {
        !restored && age < if again { 1.0 } else { EVERY_DAYS }
    }) {
        return Ok(());
    }
    if emptied(state, at, last.is_some()).await? {
        return Err(format!(
            "target {id} shows none of its objects; it is not filled again by itself"
        ));
    }
    let r = check_target(state, id).await?;
    tracing::info!(
        "target {id}: {} checked, {} copied, {} repaired, {} lost, {} unexplained, {} not readable",
        r.checked,
        r.copied,
        r.repaired,
        r.lost.len(),
        r.unexplained.len(),
        r.unreadable.len()
    );
    Ok(())
}

pub async fn worker(state: SharedState) {
    loop {
        state.begin_round("check");
        let _ = round(&state).await;
        tokio::select! {
            _ = state.check_notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(600)) => {}
        }
    }
}
