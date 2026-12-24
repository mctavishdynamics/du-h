//! The separate rooms on a disk of the server: for files, for uploads that
//! are not finished and for previews. One that is full never takes room from
//! the others.

use drive_archive::layout;
use drive_protocol as wire;

use crate::problem::{Problem, Result};
use crate::AppState;

type Res<T> = std::result::Result<T, String>;

/// What a target holds of each kind, in bytes.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Used {
    pub data: i64,
    pub staging: i64,
    pub cache: i64,
}

pub(crate) async fn used(state: &AppState, at: usize) -> Res<Used> {
    let id = state.targets[at].target_id();
    let (all, cache, staging): (i64, i64, i64) = sqlx::query_as(
        "SELECT coalesce((SELECT bytes FROM target_usage WHERE target_id = $1), 0), \
           coalesce((SELECT cache_bytes FROM target_usage WHERE target_id = $1), 0), \
           coalesce((SELECT sum(r.length) FROM upload_sessions s \
             JOIN receipts c ON c.session_id = s.session_id \
             JOIN replicas r ON r.target_id = $1 \
               AND r.key = $2 || encode(s.vault_id, 'hex') || '/' || encode(c.object_id, 'hex') \
             WHERE s.state <> 'committed'), 0)::bigint",
    )
    .bind(id)
    .bind(layout::OBJECTS_PREFIX)
    .fetch_one(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(Used {
        data: (all - cache - staging).max(0),
        staging: staging.max(0),
        cache: cache.max(0),
    })
}

/// Refuses a preview where the room for them is used up. Without one, files
/// keep theirs.
pub(crate) async fn preview_fits(state: &AppState, at: usize, bytes: u64) -> Result<()> {
    let Some(most) = state.quotas[at].cache else {
        return Ok(());
    };
    let used = used(state, at).await.map_err(Problem::internal)?.cache as u64;
    if used + bytes <= most {
        return Ok(());
    }
    Err(Problem::new(
        axum::http::StatusCode::INSUFFICIENT_STORAGE,
        "cacheFull",
        "the room for previews at this service is used up; the file itself is not affected",
    ))
}

/// Refuses a copy at a target whose room for its kind is used up.
pub(crate) async fn copy_fits(state: &AppState, id: &str, key: &str, bytes: u64) -> Res<()> {
    let Some(at) = state.targets.iter().position(|t| t.target_id() == id) else {
        return Ok(());
    };
    let q = state.quotas[at];
    if key.starts_with(layout::DERIVATIVES_PREFIX) {
        return preview_fits(state, at, bytes)
            .await
            .map_err(|_| format!("target {id}: the room for previews is used up"));
    }
    // Records are small, and history never waits for room.
    if !key.starts_with(layout::OBJECTS_PREFIX) {
        return Ok(());
    }
    if let Some(most) = q.data {
        let used = used(state, at).await?;
        if (used.data + used.staging) as u64 + bytes > most {
            return Err(format!("target {id}: the room for files is used up"));
        }
    }
    Ok(())
}

/// The rooms that the operator set at a target, for the devices.
pub(crate) async fn shown(state: &AppState, at: usize) -> Res<Vec<wire::Quota>> {
    let q = state.quotas[at];
    if q.data.or(q.staging).or(q.cache).is_none() {
        return Ok(Vec::new());
    }
    let used = used(state, at).await?;
    let all = [
        ("data", used.data, q.data),
        ("staging", used.staging, q.staging),
        ("cache", used.cache, q.cache),
    ];
    Ok(all
        .into_iter()
        .filter_map(|(kind, used, limit)| {
            Some(wire::Quota {
                kind: kind.into(),
                used_bytes: used as u64,
                limit_bytes: limit?,
            })
        })
        .collect())
}

/// What the owner is told of a room that fills, with a key for it.
pub(crate) async fn warnings(state: &AppState, at: usize) -> Res<Vec<(String, String)>> {
    let id = state.targets[at].target_id();
    let mut out = Vec::new();
    for q in shown(state, at).await? {
        let part = 100.0 * q.used_bytes as f64 / q.limit_bytes.max(1) as f64;
        let (from, what) = match q.kind.as_str() {
            "data" => (
                state.limits.disk_alert_percent as f64,
                "files is nearly used up. New files need more room there",
            ),
            "staging" => (
                95.0,
                "unfinished uploads is used up. New uploads wait until others end",
            ),
            _ => (
                95.0,
                "previews is used up. New previews are not kept; files are not affected",
            ),
        };
        if part >= from {
            out.push((
                format!("room-{}:{id}", q.kind),
                format!("At the storage {id} the room for {what}."),
            ));
        }
    }
    Ok(out)
}
