//! Where the objects of a version go. By default every storage holds
//! everything: the first one takes each upload and the others get a copy.
//! With `spread` in the configuration each object is kept at a number of
//! storages that the operator sets, so that a full storage is no end. The
//! signed records go to every storage in both cases, since they are small
//! and tell a reader what there is.
//!
//! The `replicas` table says which storage has a copy that was read back.
//! An object with fewer such copies than asked for is short, and the filler
//! copies it to another storage that takes objects.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use drive_archive::{layout, Digest, Id};
use drive_protocol as wire;
use sqlx::Row;

use crate::config::TargetState;
use crate::problem::{Problem, Result};
use crate::replicate::{copy_item, Failed, Item};
use crate::storage::verify_read_back;
use crate::{fault, AppState};

type Res<T> = std::result::Result<T, String>;

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

/// The key of an object, from the columns `s.vault_id` and `c.object_id`.
/// It is the form of `layout::object_key`.
fn key_sql() -> String {
    format!(
        "'{}' || encode(s.vault_id, 'hex') || '/' || encode(c.object_id, 'hex')",
        layout::OBJECTS_PREFIX
    )
}

/// What the service remembers under a name.
pub(crate) async fn fact(state: &AppState, name: &str) -> Res<Option<String>> {
    sqlx::query_scalar("SELECT value FROM service_state WHERE name = $1")
        .bind(name)
        .fetch_optional(&state.db)
        .await
        .map_err(e)
}

pub(crate) async fn note(state: &AppState, name: &str, value: &str) -> Res<()> {
    sqlx::query(
        "INSERT INTO service_state (name, value) VALUES ($1, $2) \
         ON CONFLICT (name) DO UPDATE SET value = excluded.value",
    )
    .bind(name)
    .bind(value)
    .execute(&state.db)
    .await
    .map_err(e)?;
    Ok(())
}

/// Before anything else reads or writes: the copies that the first storage
/// has from before they were listed, and what a change of the configuration
/// means for the objects that are there.
pub(crate) async fn begin(state: &AppState) -> Res<()> {
    list_primary(state).await?;
    left_behind(state).await?;
    states(state).await?;
    let before = fact(state, "placement").await?;
    let now = match (state.placement.spread, before.as_deref()) {
        (true, _) => "spread",
        // What was spread is brought together again.
        (false, Some("spread" | "mixed")) => "mixed",
        (false, _) => "everywhere",
    };
    if now == "spread" && before.as_deref() != Some("spread") {
        // An older service would say that the first storage has everything.
        sqlx::query("INSERT INTO schema_version (version, oldest_service) VALUES ($1, $1)")
            .bind(crate::db::SCHEMA_VERSION)
            .execute(&state.db)
            .await
            .map_err(e)?;
        tracing::warn!(
            "the objects are spread now, {} copies of each: no storage alone restores a vault",
            state.copies()
        );
    }
    state
        .mixed
        .store(now == "mixed", std::sync::atomic::Ordering::SeqCst);
    note(state, "placement", now).await
}

/// Until now the database did not list what the first storage has, because it
/// had everything.
async fn list_primary(state: &AppState) -> Res<()> {
    if fact(state, "primary-listed").await?.is_some() {
        return Ok(());
    }
    let id = state.primary().target_id();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO replicas (target_id, key, vault_id, length, digest, verified_at) \
         SELECT $1, {}, s.vault_id, c.length, c.digest, c.verified_at FROM receipts c \
           JOIN upload_sessions s ON s.session_id = c.session_id WHERE c.deleted_at IS NULL \
         UNION ALL SELECT $1, record_key, vault_id, length(bytes), digest, now() FROM manifests \
           WHERE bytes IS NOT NULL \
         UNION ALL SELECT $1, record_key, vault_id, length(bytes), digest, now() FROM revisions \
           WHERE state = 'visible' \
         UNION ALL SELECT $1, record_key, vault_id, length, digest, now() FROM sidecars \
           WHERE length IS NOT NULL \
         ON CONFLICT DO NOTHING",
        key_sql()
    )))
    .bind(id)
    .execute(&state.db)
    .await
    .map_err(e)?;
    note(state, "primary-listed", id).await
}

/// Refuses to go on without a storage that has the only copy of something.
async fn left_behind(state: &AppState) -> Res<()> {
    let here: Vec<&str> = state.targets.iter().map(|t| t.target_id()).collect();
    let lost: Vec<(String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT r.target_id, count(*) FROM receipts c \
         JOIN upload_sessions s ON s.session_id = c.session_id \
         JOIN replicas r ON r.key = {} \
         WHERE c.deleted_at IS NULL AND s.state = 'committed' AND r.target_id <> ALL($1) \
           AND r.target_id NOT LIKE 'customer-%' \
           AND NOT EXISTS (SELECT 1 FROM replicas o WHERE o.key = r.key AND o.target_id = ANY($1)) \
         GROUP BY 1 ORDER BY 1",
        key_sql()
    )))
    .bind(&here)
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    let Some((id, n)) = lost.first() else {
        return Ok(());
    };
    let why = format!(
        "the storage {id} is not in use any more, but only it has {n} stored objects. Put it into the \
         configuration again with state = \"draining\" and wait until it is empty. If it is lost for good, \
         run `drive-service --config <file> accept-lost-target {id}`"
    );
    if crate::restored::just_restored(state).await? {
        tracing::warn!("{why}");
        return Ok(());
    }
    Err(why)
}

/// Forgets what a storage had that is lost and not in the configuration.
pub(crate) async fn accept_lost(state: &AppState, id: &str) -> Res<u64> {
    if state.targets.iter().any(|t| t.target_id() == id) {
        return Err(format!(
            "the storage {id} is still in the configuration; remove it there first"
        ));
    }
    let gone = sqlx::query("DELETE FROM replicas WHERE target_id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(e)?;
    Ok(gone.rows_affected())
}

// -- targets that go ---------------------------------------------------------------

async fn unnote(state: &AppState, name: &str) -> Res<()> {
    sqlx::query("DELETE FROM service_state WHERE name = $1")
        .bind(name)
        .execute(&state.db)
        .await
        .map_err(e)?;
    Ok(())
}

/// The targets that are retired and whose drain was complete.
pub(crate) async fn retired(db: &sqlx::PgPool, config: &crate::config::Config) -> Res<Vec<String>> {
    let mut out = Vec::new();
    for t in &config.targets {
        if t.state() != TargetState::Retired {
            continue;
        }
        let empty: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM service_state WHERE name = $1)")
                .bind(format!("drained:{}", t.id()))
                .fetch_one(db)
                .await
                .map_err(e)?;
        if empty {
            out.push(t.id().to_string());
        } else {
            tracing::warn!(
                "the storage {} still has what the others lack; it is drained before it is retired",
                t.id()
            );
        }
    }
    Ok(out)
}

/// Brings what the database remembers of the targets in line with the
/// configuration: which of them go, and how many copies there were.
async fn states(state: &AppState) -> Res<()> {
    for (at, t) in state.targets.iter().enumerate() {
        let id = t.target_id();
        if state.counts(at) {
            unnote(state, &format!("drained:{id}")).await?;
            unnote(state, &format!("drain-ready:{id}")).await?;
        }
    }
    // The record of a target that is gone goes too: were it to come back, it
    // would be a new one.
    let here: Vec<&str> = state.targets.iter().map(|t| t.target_id()).collect();
    let empty: Vec<String> =
        sqlx::query_scalar("SELECT substr(name, 9) FROM service_state WHERE name LIKE 'drained:%'")
            .fetch_all(&state.db)
            .await
            .map_err(e)?;
    for id in empty.iter().filter(|id| !here.contains(&id.as_str())) {
        for sql in [
            "DELETE FROM replicas WHERE target_id = $1",
            "DELETE FROM replica_progress WHERE target_id = $1",
            "DELETE FROM missing_objects WHERE target_id = $1",
            "DELETE FROM target_checks WHERE target_id = $1",
            "DELETE FROM target_health WHERE target_id = $1",
        ] {
            sqlx::query(sql)
                .bind(id)
                .execute(&state.db)
                .await
                .map_err(e)?;
        }
        unnote(state, &format!("drain-ready:{id}")).await?;
    }
    let before = fact(state, "copies")
        .await?
        .and_then(|n| n.parse::<usize>().ok());
    let copies = match before.filter(|_| state.drains()) {
        Some(n) => n,
        None => state.targets.len(),
    };
    state
        .remembered
        .store(copies, std::sync::atomic::Ordering::SeqCst);
    note(state, "copies", &copies.to_string()).await
}

/// Objects of the target with fewer copies than they should have at the ones
/// that stay.
async fn held_only(state: &AppState, at: usize) -> Res<i64> {
    let counts = counting(state);
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM receipts c JOIN upload_sessions s ON s.session_id = c.session_id \
         JOIN replicas x ON x.target_id = $2 AND x.key = {0} \
         WHERE c.deleted_at IS NULL AND s.state IN ('committed', 'open') \
           AND (SELECT count(*) FROM replicas r WHERE r.key = {0} AND r.target_id = ANY($1)) < {1}",
        key_sql(),
        state.copies()
    )))
    .bind(&counts)
    .bind(state.targets[at].target_id())
    .fetch_one(&state.db)
    .await
    .map_err(e)
}

/// Stored objects with fewer copies than they should have at the targets that
/// stay, wherever the others are. A copy that was written and not noted, as
/// after a stop, shows only here.
async fn short_of_copies(state: &AppState) -> Res<i64> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM receipts c JOIN upload_sessions s ON s.session_id = c.session_id \
         WHERE c.deleted_at IS NULL AND s.state = 'committed' \
           AND (SELECT count(*) FROM replicas r WHERE r.key = {} AND r.target_id = ANY($1)) < {}",
        key_sql(),
        state.copies()
    )))
    .bind(counting(state))
    .fetch_one(&state.db)
    .await
    .map_err(e)
}

fn counting(state: &AppState) -> Vec<String> {
    let all = state.targets.iter().enumerate();
    all.filter(|(at, _)| state.counts(*at))
        .map(|(_, t)| t.target_id().to_string())
        .collect()
}

/// Why a target cannot go yet; none when everything that it has is at the
/// others. Whether those were read since is another question.
async fn holds_back(state: &AppState, left: i64) -> Res<Option<String>> {
    let counting = counting(state);
    if left > 0 {
        return Ok(Some(if counting.len() < state.copies() {
            format!(
                "each object should have {0} copies, and only {1} storages stay. Add a storage, or say \
                 with copies = {1} in [placement] that fewer copies are enough",
                state.copies(),
                counting.len()
            )
        } else {
            format!("{left} objects have too few copies at the other storages")
        }));
    }
    if state.mixed() {
        return Ok(Some(
            "the objects are being brought together at every storage".into(),
        ));
    }
    for (i, t) in state.targets.iter().enumerate() {
        let id = t.target_id();
        if !state.counts(i) {
            continue;
        }
        let answers = state.answers.lock().expect("answers").get(id).cloned();
        if answers.is_some_and(|(_, problem)| problem.is_some()) {
            return Ok(Some(format!("the storage {id} does not answer")));
        }
        if i > 0 && state.takes(i) {
            let behind: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM vaults v WHERE \
                   coalesce((SELECT max(number) FROM revisions r \
                     WHERE r.vault_id = v.vault_id AND r.state = 'visible'), 0) \
                   > coalesce((SELECT covered FROM replica_progress p \
                     WHERE p.vault_id = v.vault_id AND p.target_id = $1), 0))",
            )
            .bind(id)
            .fetch_one(&state.db)
            .await
            .map_err(e)?;
            if behind {
                return Ok(Some(format!("the storage {id} is not up to date")));
            }
        }
    }
    Ok(None)
}

/// The target that stays and was not read as a whole, without a loss, since a
/// time.
async fn unread(state: &AppState, since: &str) -> Res<Option<String>> {
    for id in counting(state) {
        let good: Option<bool> = sqlx::query_scalar(
            "SELECT lost = 0 AND unreadable = 0 FROM target_checks \
             WHERE target_id = $1 AND started_at >= $2::timestamptz",
        )
        .bind(&id)
        .bind(since)
        .fetch_optional(&state.db)
        .await
        .map_err(e)?;
        match good {
            Some(true) => {}
            Some(false) => {
                return Ok(Some(format!(
                    "the check of the storage {id} found a problem"
                )))
            }
            None => {
                return Ok(Some(format!(
                    "the storage {id} is read back as a whole first; that goes on by itself"
                )))
            }
        }
    }
    Ok(None)
}

async fn clock(state: &AppState) -> Res<String> {
    sqlx::query_scalar("SELECT now()::text")
        .fetch_one(&state.db)
        .await
        .map_err(e)
}

/// Looks whether everything on a target that goes is elsewhere now, and notes
/// it.
pub(crate) async fn drain(state: &AppState, pace: &mut Pace) -> Res<()> {
    if !state.drains() {
        return Ok(());
    }
    let Some(seen) = pace.due(state).await? else {
        return Ok(());
    };
    let looked = Instant::now();
    for (at, t) in state.targets.iter().enumerate() {
        if state.counts(at) {
            continue;
        }
        let id = t.target_id();
        let ready = format!("drain-ready:{id}");
        let left = held_only(state, at).await?;
        let known = fact(state, &format!("drained:{id}")).await?.is_some();
        // Once everything was elsewhere, new files are no matter of this one.
        let short = if known {
            0
        } else {
            short_of_copies(state).await?
        };
        let why = if left > 0 {
            unnote(state, &ready).await?;
            holds_back(state, left).await?
        } else if short > 0 {
            holds_back(state, short).await?
        } else if known {
            // Nothing new comes to it.
            None
        } else {
            // From here on everything that stays is read once more.
            let since = match fact(state, &ready).await? {
                Some(since) => since,
                None => {
                    let now = clock(state).await?;
                    note(state, &ready, &now).await?;
                    state.check_notify.notify_one();
                    now
                }
            };
            match holds_back(state, left).await? {
                Some(why) => Some(why),
                None => unread(state, &since).await?,
            }
        };
        note(
            state,
            &format!("drain-left:{id}"),
            &left.max(short).to_string(),
        )
        .await?;
        match why {
            Some(why) => {
                unnote(state, &format!("drained:{id}")).await?;
                note(state, &format!("drain-why:{id}"), &why).await?;
            }
            None => {
                unnote(state, &format!("drain-why:{id}")).await?;
                note(state, &format!("drained:{id}"), "yes").await?;
                if !known {
                    tracing::warn!(
                        "everything on the storage {id} is elsewhere now: set its state to retired and restart"
                    );
                }
            }
        }
    }
    pace.last = Some((Instant::now(), looked.elapsed(), seen));
    Ok(())
}

/// How far a target that goes is, for the devices.
pub(crate) async fn drain_of(state: &AppState, at: usize) -> Result<Option<wire::Drain>> {
    if state.counts(at) {
        return Ok(None);
    }
    let id = state.targets[at].target_id();
    let ask = |name: String| async move { fact(state, &name).await.map_err(Problem::internal) };
    let done = ask(format!("drained:{id}")).await?.is_some();
    Ok(Some(wire::Drain {
        done,
        left_objects: ask(format!("drain-left:{id}"))
            .await?
            .and_then(|n| n.parse().ok()),
        why: match done {
            true => None,
            false => Some(
                ask(format!("drain-why:{id}"))
                    .await?
                    .unwrap_or_else(|| "the service did not look yet".into()),
            ),
        },
    }))
}

// -- room --------------------------------------------------------------------------

/// What a storage can still take.
#[derive(Clone, Copy, Debug)]
struct Room {
    at: usize,
    /// Up to the capacity warning.
    early: i64,
    /// Up to the reserve.
    most: i64,
    /// The same once every upload that is not finished has ended.
    later: i64,
}

/// What open uploads may still store at each storage.
async fn in_flight(
    db: &mut sqlx::PgConnection,
) -> std::result::Result<HashMap<String, i64>, sqlx::Error> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT coalesce(p.target_id, s.target_id), sum(b.bound)::bigint FROM upload_sessions s \
         CROSS JOIN LATERAL unnest(s.bounds) WITH ORDINALITY b (bound, n) \
         LEFT JOIN upload_places p ON p.session_id = s.session_id \
           AND b.n > p.first_segment AND b.n <= p.end_segment \
         WHERE s.state = 'open' AND NOT EXISTS (SELECT 1 FROM receipts r \
           WHERE r.session_id = s.session_id AND r.segment_index = b.n - 1) GROUP BY 1",
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The room of each storage that takes objects and answers, in the order of
/// the configuration.
async fn rooms(state: &AppState) -> Result<Vec<Room>> {
    let held = {
        let mut db = state.db.acquire().await?;
        in_flight(&mut db).await?
    };
    let mut out = Vec::new();
    for (at, t) in state.targets.iter().enumerate() {
        if !state.takes(at) || (!state.placement.spread && at > 0) {
            continue;
        }
        let known = state
            .answers
            .lock()
            .expect("answers")
            .get(t.target_id())
            .cloned();
        if state.placement.spread && known.is_some_and(|(_, problem)| problem.is_some()) {
            continue;
        }
        // A disk that hangs holds up no upload for longer.
        let asked = tokio::time::timeout(Duration::from_secs(5), crate::health::space(state, at));
        let space = match asked.await.unwrap_or(Err("no answer".into())) {
            Ok(s) => s,
            Err(_) if state.placement.spread => continue,
            // The upload itself finds out that the storage is away.
            Err(_) => None,
        };
        let held = held.get(t.target_id()).copied().unwrap_or(0);
        let mut room = match space {
            None => Room {
                at,
                early: i64::MAX,
                most: i64::MAX,
                later: i64::MAX,
            },
            Some(s) => {
                let free = s.free as i64 - held;
                let kept = s.total / 100 * (100 - state.limits.disk_alert_percent.min(100));
                let most = free - state.limits.disk_reserve_bytes as i64;
                Room {
                    at,
                    early: most.min(free - kept as i64),
                    most,
                    later: most,
                }
            }
        };
        let q = state.quotas[at];
        if q.data.is_some() || q.staging.is_some() {
            let used = crate::quotas::used(state, at)
                .await
                .map_err(Problem::internal)?;
            // An upload takes from the room for files too, since it goes there.
            if let Some(data) = q.data {
                let left = data as i64 - used.data - used.staging - held;
                let kept = data / 100 * (100 - state.limits.disk_alert_percent.min(100));
                room.early = room.early.min(left - kept as i64);
                room.most = room.most.min(left);
                room.later = room.later.min(left);
            }
            if let Some(staging) = q.staging {
                let left = staging as i64 - used.staging - held;
                room.early = room.early.min(left);
                room.most = room.most.min(left);
                room.later = room.later.min(staging as i64);
            }
        }
        out.push(room);
    }
    Ok(out)
}

/// Where an upload lands: segments from the first up to the second number go
/// to the storage.
pub(crate) type Landing = Vec<(usize, usize, usize)>;

/// Chooses where a new version lands: whole at the first storage below its
/// capacity warning, then whole at any with room, then in parts.
/// The targets that are `wanted` come before the others at each step.
pub(crate) async fn land(state: &AppState, bounds: &[u64], wanted: &[String]) -> Result<Landing> {
    let all: i64 = bounds.iter().sum::<u64>() as i64;
    let mut rooms = rooms(state).await?;
    prefer(state, &mut rooms, wanted);
    if rooms.is_empty() {
        return Err(Problem::unavailable(
            "targetUnavailable",
            "no storage takes an upload now",
            30,
        ));
    }
    match choose(&rooms, bounds) {
        Some(l) => Ok(l),
        None if {
            let later: Vec<Room> = rooms
                .iter()
                .map(|r| Room {
                    most: r.later,
                    ..*r
                })
                .collect();
            choose(&later, bounds).is_some()
        } =>
        {
            Err(Problem::unavailable(
                "stagingFull",
                "the room for unfinished uploads is used up; it goes on when others have ended",
                30,
            ))
        }
        None => {
            let free = rooms.iter().map(|r| r.most).max().unwrap_or(0);
            tracing::warn!("an upload of {all} bytes has no room at any storage");
            Err(Problem::new(
                axum::http::StatusCode::INSUFFICIENT_STORAGE,
                "storageFull",
                "the storage of the service is nearly full; it takes no new upload of this size",
            )
            .with(serde_json::json!({ "freeBytes": free.max(0) })))
        }
    }
}

/// Puts the rooms at the wanted targets first, in the order they are wanted.
fn prefer(state: &AppState, rooms: &mut [Room], wanted: &[String]) {
    rooms.sort_by_key(|r| {
        let id = state.targets[r.at].target_id();
        wanted.iter().position(|w| w == id).unwrap_or(usize::MAX)
    });
}

fn choose(rooms: &[Room], bounds: &[u64]) -> Option<Landing> {
    let all = bounds.iter().sum::<u64>() as i64;
    let whole = rooms
        .iter()
        .find(|r| r.early >= all)
        .or_else(|| rooms.iter().find(|r| r.most >= all));
    if let Some(r) = whole {
        return Some(vec![(0, bounds.len(), r.at)]);
    }
    if rooms.len() < 2 {
        return None;
    }
    // In parts: each storage takes a run of segments, the one with the most
    // room first.
    let mut left: Vec<Room> = rooms.to_vec();
    let mut out: Landing = Vec::new();
    let mut now: Option<usize> = None;
    for (n, &bound) in bounds.iter().enumerate() {
        let bound = bound as i64;
        let at = match now.filter(|&i| left[i].most >= bound) {
            Some(i) => i,
            None => {
                let i = (0..left.len()).max_by_key(|&i| left[i].most)?;
                if left[i].most < bound {
                    return None;
                }
                out.push((n, n, left[i].at));
                i
            }
        };
        now = Some(at);
        left[at].most -= bound;
        out.last_mut()?.1 = n + 1;
    }
    Some(out)
}

/// The storage that takes one segment of a session: the one chosen at its
/// start, or another when that one takes nothing any more.
pub(crate) async fn landing_of(
    state: &AppState,
    session: Id,
    index: u64,
    length: u64,
) -> Result<usize> {
    if !state.placement.spread {
        return Ok(0);
    }
    let (chosen, wanted): (String, Vec<String>) = sqlx::query_as(
        "SELECT coalesce((SELECT p.target_id FROM upload_places p WHERE p.session_id = s.session_id \
           AND $2 >= p.first_segment AND $2 < p.end_segment), s.target_id), s.wanted \
         FROM upload_sessions s WHERE s.session_id = $1",
    )
    .bind(session.0.as_slice())
    .bind(index as i64)
    .fetch_one(&state.db)
    .await?;
    let at = state.targets.iter().position(|t| t.target_id() == chosen);
    match at.filter(|&at| state.takes(at)) {
        Some(at) => Ok(at),
        None => Ok(land(state, &[length], &wanted).await?[0].2),
    }
}

/// Keeps where a session lands, in the transaction that makes it.
pub(crate) async fn keep_landing(
    state: &AppState,
    tx: &mut sqlx::PgConnection,
    session: &[u8],
    landing: &Landing,
) -> std::result::Result<(), sqlx::Error> {
    if landing.len() < 2 {
        return Ok(());
    }
    for (first, end, at) in landing {
        sqlx::query(
            "INSERT INTO upload_places (session_id, first_segment, end_segment, target_id) \
             SELECT session_id, $2, $3, $4 FROM upload_sessions WHERE session_id = $1",
        )
        .bind(session)
        .bind(*first as i64)
        .bind(*end as i64)
        .bind(state.targets[*at].target_id())
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

// -- copies ------------------------------------------------------------------------

/// The condition for an object `c` of a session `s` that is short, and the
/// identifiers of the storages whose copies count.
fn short_sql(state: &AppState) -> (String, Vec<String>) {
    let ids = |want: &dyn Fn(usize) -> bool| -> Vec<String> {
        let all = state.targets.iter().enumerate();
        all.filter(|(i, _)| want(*i))
            .map(|(_, t)| t.target_id().to_string())
            .collect()
    };
    let have = format!(
        "(SELECT count(*) FROM replicas r WHERE r.key = {} AND r.target_id = ANY($1))",
        key_sql()
    );
    if state.mixed() {
        // Everything belongs everywhere again.
        let takes = ids(&|i| state.takes(i));
        (format!("{have} < {}", takes.len()), takes)
    } else {
        let counts = ids(&|i| state.counts(i));
        (format!("{have} < {}", state.copies()), counts)
    }
}

/// How many objects of visible versions have fewer copies than they should,
/// with their bytes: of one vault, or of all.
pub(crate) async fn short(state: &AppState, vault: Option<Id>) -> Res<(i64, i64)> {
    if !state.places() {
        return Ok((0, 0));
    }
    let (short, counts) = short_sql(state);
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT count(*), coalesce(sum(c.length), 0)::bigint FROM receipts c \
         JOIN upload_sessions s ON s.session_id = c.session_id \
         WHERE c.deleted_at IS NULL AND s.state = 'committed' AND ($2::bytea IS NULL OR s.vault_id = $2) \
           AND {short}"
    )))
    .bind(&counts)
    .bind(vault.map(|v| v.0.to_vec()))
    .fetch_one(&state.db)
    .await
    .map_err(e)
}

/// When the filler looked last, how long that took, and what it saw then.
#[derive(Default)]
pub struct Pace {
    last: Option<(Instant, Duration, String)>,
    /// It did not get to its end, and is tried again soon.
    again: bool,
}

impl Pace {
    /// True when something changed, or after a pause that grows with the
    /// work of the look itself.
    async fn due(&self, state: &AppState) -> Res<Option<String>> {
        let now: String = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM revisions WHERE state = 'visible') || ' ' || \
               coalesce((SELECT string_agg(target_id || objects, ' ' ORDER BY target_id) FROM target_usage), '') \
               || coalesce((SELECT max(finished_at)::text FROM target_checks), '')",
        )
        .fetch_one(&state.db)
        .await
        .map_err(e)?;
        let wait = |took: Duration, least: u64| (took * 20).max(Duration::from_secs(least));
        Ok(match &self.last {
            Some((at, took, seen))
                if *seen == now && at.elapsed() < wait(*took, if self.again { 5 } else { 30 }) =>
            {
                None
            }
            Some((at, took, _)) if at.elapsed() < wait(*took, 0) => None,
            _ => Some(now),
        })
    }
}

/// How many short objects one look takes.
const SOME: i64 = 2000;

/// Gives short objects their copies. Those of one version go to one storage
/// while it has room.
pub(crate) async fn fill(state: &AppState, pace: &mut Pace) -> Res<()> {
    if !state.places() {
        return Ok(());
    }
    let Some(seen) = pace.due(state).await? else {
        return Ok(());
    };
    let started = Instant::now();
    let (short, counts) = short_sql(state);
    let mut after: (Vec<u8>, i64) = (Vec::new(), -1);
    let mut left = 0usize;
    let mut problem = None;
    let mut took = Duration::ZERO;
    loop {
        let looked = Instant::now();
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT s.session_id, c.segment_index, s.vault_id, c.object_id, c.length, c.digest, \
               ARRAY(SELECT target_id FROM replicas r WHERE r.key = {} AND r.target_id = ANY($1)), s.wanted \
             FROM receipts c JOIN upload_sessions s ON s.session_id = c.session_id \
             WHERE c.deleted_at IS NULL AND (s.state = 'committed' OR $2 AND s.state = 'open') \
               AND (s.session_id, c.segment_index) > ($3, $4) AND {short} \
             ORDER BY s.session_id, c.segment_index LIMIT {SOME}",
            key_sql()
        )))
        .bind(&counts)
        .bind(state.drains())
        .bind(&after.0)
        .bind(after.1)
        .fetch_all(&state.db)
        .await
        .map_err(e)?;
        took = took.max(looked.elapsed());
        let Some(last) = rows.last() else { break };
        after = (last.get(0), last.get(1));
        let mut versions: BTreeMap<Vec<u8>, Vec<Short>> = BTreeMap::new();
        for r in &rows {
            versions.entry(r.get(0)).or_default().push(Short {
                vault: Id::from_slice(&r.get::<Vec<u8>, _>(2)).map_err(|x| x.message)?,
                object: Id::from_slice(&r.get::<Vec<u8>, _>(3)).map_err(|x| x.message)?,
                length: r.get::<i64, _>(4) as u64,
                digest: Digest::from_slice(&r.get::<Vec<u8>, _>(5)).map_err(|x| x.message)?,
                held: r.get(6),
                wanted: r.get(7),
            });
        }
        for objects in versions.into_values() {
            left += fill_version(state, objects, &mut problem).await?;
        }
        if (rows.len() as i64) < SOME {
            break;
        }
    }
    if left == 0 && problem.is_none() && state.mixed() {
        // Every storage has everything again.
        note(state, "placement", "everywhere").await?;
        state
            .mixed
            .store(false, std::sync::atomic::Ordering::SeqCst);
        tracing::info!("every storage holds every object again");
    }
    if left > 0 {
        tracing::warn!("{left} stored objects have fewer copies than they should");
    }
    tracing::debug!("copies: looked for {:?}", started.elapsed());
    pace.last = Some((Instant::now(), took, seen));
    pace.again = problem.is_some();
    problem.map_or(Ok(()), Err)
}

/// An object with too few copies.
struct Short {
    vault: Id,
    object: Id,
    length: u64,
    digest: Digest,
    held: Vec<String>,
    wanted: Vec<String>,
}

/// Gives the objects of one version their copies. Returns how many still
/// have too few.
async fn fill_version(
    state: &AppState,
    objects: Vec<Short>,
    problem: &mut Option<String>,
) -> Res<usize> {
    let all: i64 = objects.iter().map(|o| o.length as i64).sum();
    let mut rooms: Vec<Room> = Vec::new();
    if state.mixed() {
        let takes = (0..state.targets.len()).filter(|&i| state.takes(i));
        rooms.extend(takes.map(|at| Room {
            at,
            early: i64::MAX,
            most: i64::MAX,
            later: i64::MAX,
        }));
    } else {
        rooms.extend(self::rooms(state).await.map_err(|x| x.message)?);
        if let Some(o) = objects.first() {
            prefer(state, &mut rooms, &o.wanted);
        }
        // A stable sort: the order of the configuration decides the rest.
        rooms.sort_by_key(|r| (r.early < all, r.most < all));
    }
    let wanted = if state.mixed() {
        rooms.len()
    } else {
        state.copies()
    };
    let mut left = 0;
    for mut o in objects {
        let item = Item {
            key: layout::object_key(&o.vault, &o.object),
            length: Some(o.length),
            digest: o.digest,
        };
        // A copy that the database does not know, as after its restore.
        for (at, t) in state.targets.iter().enumerate() {
            if o.held.len() >= wanted
                || !state.counts(at)
                || o.held.iter().any(|h| h == t.target_id())
            {
                continue;
            }
            let there = t.stat(&item.key).await.ok().flatten();
            if there.is_some_and(|s| s.length == o.length)
                && verify_read_back(t.as_ref(), &item.key, o.length, &o.digest)
                    .await
                    .unwrap_or(false)
            {
                crate::replicate::record(
                    state,
                    t.target_id(),
                    o.vault,
                    &item.key,
                    o.length,
                    &o.digest,
                )
                .await?;
                o.held.push(t.target_id().into());
            }
        }
        for room in &mut rooms {
            if o.held.len() >= wanted {
                break;
            }
            let t = &state.targets[room.at];
            if room.most < o.length as i64 || o.held.iter().any(|h| h == t.target_id()) {
                continue;
            }
            // What a plan or the cleanup takes gets no new copy, also when
            // that happened while it was copied.
            if !crate::check::object_wanted(state, o.vault, &item.key).await? {
                o.held.resize(wanted, String::new());
                break;
            }
            match copy_item(state, t.as_ref(), o.vault, &item).await {
                Ok(()) => {
                    fault::point("after-placed-copy");
                    if !crate::check::object_wanted(state, o.vault, &item.key).await? {
                        crate::replicate::forget(state, t.as_ref(), &item.key).await?;
                        o.held.resize(wanted, String::new());
                        break;
                    }
                    room.most = room.most.saturating_sub(o.length as i64);
                    o.held.push(t.target_id().into());
                }
                Err(Failed::Missing(why)) => {
                    tracing::error!("no storage has {}: {why}", item.key);
                    break;
                }
                Err(Failed::Other(why)) => {
                    tracing::warn!("a copy to {}: {why}", t.target_id());
                    problem.get_or_insert(why);
                    // It is asked again at the next look.
                    room.most = -1;
                }
            }
        }
        left += usize::from(o.held.len() < wanted);
    }
    Ok(left)
}

/// How the objects of a vault are placed, for its devices.
pub(crate) async fn info(state: &AppState, vault: Id) -> Result<wire::PlacementInfo> {
    let (objects, bytes) = short(state, Some(vault)).await.map_err(Problem::internal)?;
    Ok(wire::PlacementInfo {
        spread: state.placement.spread,
        copies: state.copies() as u64,
        short_objects: objects as u64,
        short_bytes: bytes as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(at: usize, early: i64, most: i64) -> Room {
        Room {
            at,
            early,
            most,
            later: most,
        }
    }

    #[test]
    fn a_version_stays_whole_while_one_storage_has_room() {
        let bounds = [10, 10, 10];
        let two = |a, b| choose(&[a, b], &bounds);
        assert_eq!(two(room(0, 30, 50), room(1, 99, 99)), Some(vec![(0, 3, 0)]));
        // At its warning the first gives way to the second.
        assert_eq!(two(room(0, 29, 50), room(1, 30, 99)), Some(vec![(0, 3, 1)]));
        // Both are past it: the first with room at all.
        assert_eq!(two(room(0, 0, 50), room(1, 0, 99)), Some(vec![(0, 3, 0)]));
    }

    #[test]
    fn a_version_that_fits_nowhere_is_split_or_refused() {
        let rooms = [room(0, -5, 12), room(1, 0, 25)];
        assert_eq!(
            choose(&rooms, &[10, 10, 10]),
            Some(vec![(0, 2, 1), (2, 3, 0)])
        );
        assert_eq!(choose(&rooms, &[10, 10, 10, 10]), None);
        assert_eq!(
            choose(&rooms[..1], &[10, 10]),
            None,
            "one storage splits nothing"
        );
        assert_eq!(choose(&rooms, &[]), Some(vec![(0, 0, 1)]));
    }
}
