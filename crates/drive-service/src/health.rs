//! Watches the targets and tells the owner when something needs attention:
//! a target that cannot be reached, a copy that stays behind, an object that
//! no target has. The state of each target is in the database, so that
//! clients show what an alert says. An alert names a target and a count,
//! never a vault, a file or a key.

use std::time::{Duration, Instant};

use drive_archive::{layout, Id};
use drive_protocol as wire;
use sqlx::Row;

use crate::storage::{Space, StorageAdapter, MARK_KEY};
use crate::{Alerts, AppState, SharedState};

type Res<T> = std::result::Result<T, String>;

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

/// One thing that is wrong now. The key stays the same while it lasts.
struct Problem {
    key: String,
    text: String,
    /// How long it must last before it is worth a message.
    after: f64,
}

/// Learns the mark that a target must show. The first use of a target writes
/// it there and into the database. A target that the database knows from
/// before marks existed gets one only when it shows a vault: otherwise it
/// may be the folder of a disk that is not mounted.
pub(crate) async fn take_into_use(state: &AppState, at: usize) -> Res<()> {
    let target = &state.marked[at];
    if target.known() {
        return Ok(());
    }
    let id = target.target_id();
    let away = |why: String| format!("target {id}: {why}");
    let name = format!("target-mark:{id}");
    let kept: Option<String> =
        sqlx::query_scalar("SELECT value FROM service_state WHERE name = $1")
            .bind(&name)
            .fetch_optional(&state.db)
            .await
            .map_err(e)?;
    if let Some(mark) = kept {
        target.expect(mark.into());
        return Ok(());
    }
    let new_mark = || {
        serde_json::json!({
            "about": "Names this storage for the drive service. Not part of the archive.",
            "target": id,
            "mark": Id::random().hex(),
        })
        .to_string()
    };
    let there = target.bare().read(MARK_KEY, 4096).await;
    let mark = match there.map_err(|x| away(x.to_string()))? {
        // The database is younger than the storage, as after a restore.
        Some(bytes) => {
            let said: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
            let of = said["target"].as_str().unwrap_or_default();
            if of == id {
                String::from_utf8(bytes.to_vec()).map_err(e)?
            } else if state.targets.iter().any(|t| t.target_id() == of) {
                return Err(away(format!("it carries the mark of the storage {of}")));
            } else {
                // A copy of a storage that is not used here, or a new name.
                let mark = new_mark();
                target
                    .bare()
                    .replace_damaged(MARK_KEY, mark.clone().into())
                    .await
                    .map_err(|x| away(x.to_string()))?;
                mark
            }
        }
        None => {
            let used: bool = sqlx::query_scalar(
                "SELECT CASE WHEN $2 THEN EXISTS (SELECT 1 FROM revisions WHERE state = 'visible') \
                 ELSE EXISTS (SELECT 1 FROM replica_progress WHERE target_id = $1 AND covered > 0) END",
            )
            .bind(id)
            .bind(at == 0)
            .fetch_one(&state.db)
            .await
            .map_err(e)?;
            if used && !shows_a_vault(state, target.bare()).await? {
                return Err(away(
                    "it shows none of its objects; is the disk mounted?".into(),
                ));
            }
            let mark = new_mark();
            target
                .bare()
                .write_new(MARK_KEY, mark.clone().into())
                .await
                .map_err(|x| away(x.to_string()))?;
            mark
        }
    };
    sqlx::query("INSERT INTO service_state (name, value) VALUES ($1, $2)")
        .bind(&name)
        .bind(&mark)
        .execute(&state.db)
        .await
        .map_err(e)?;
    target.expect(mark.into());
    Ok(())
}

async fn shows_a_vault(state: &AppState, target: &dyn StorageAdapter) -> Res<bool> {
    let vaults: Vec<Vec<u8>> = sqlx::query_scalar("SELECT vault_id FROM vaults")
        .fetch_all(&state.db)
        .await
        .map_err(e)?;
    for v in vaults {
        let vault = Id::from_slice(&v).map_err(|x| x.message)?;
        let key = layout::bootstrap_key(&vault);
        if target.stat(&key).await.map_err(e)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The room of a target: its disk, or the capacity that the operator set
/// less what the service stored there.
pub(crate) async fn space(state: &AppState, at: usize) -> Res<Option<Space>> {
    let target = &state.targets[at];
    let Some(total) = state.capacity[at] else {
        return target.space().await.map_err(e);
    };
    let used: Option<i64> =
        sqlx::query_scalar("SELECT bytes FROM target_usage WHERE target_id = $1")
            .bind(target.target_id())
            .fetch_optional(&state.db)
            .await
            .map_err(e)?;
    Ok(Some(Space {
        total,
        free: total.saturating_sub(used.unwrap_or(0).max(0) as u64),
    }))
}

/// The alerts about a disk that fills: one early, one shortly before uploads
/// stop.
fn filling(out: &mut Vec<Problem>, key: &str, what: &str, total: i64, free: i64, percent: u64) {
    let used = 100.0 * (total - free) as f64 / total.max(1) as f64;
    let gib = free as f64 / f64::from(1 << 30);
    if used >= percent as f64 {
        out.push(Problem {
            key: format!("full:{key}"),
            text: format!("The disk of {what} is nearly full: {used:.0} percent are used."),
            after: 0.0,
        });
    }
    if used >= 95.0_f64.max(percent as f64) {
        out.push(Problem {
            key: format!("very-full:{key}"),
            text: format!(
                "The disk of {what} has only {gib:.1} GiB left. Make room now: a full disk stops the drive."
            ),
            after: 0.0,
        });
    }
}

/// The state of the database backup, as its container wrote it.
pub(crate) async fn database_backup(
    db: &mut sqlx::PgConnection,
) -> std::result::Result<wire::DatabaseBackup, sqlx::Error> {
    let row = sqlx::query(
        "SELECT CASE WHEN b.state = 'off' THEN 'off' WHEN b.at < now() - interval '1 day' THEN 'late' \
             ELSE coalesce(b.state, 'unknown') END, \
           extract(epoch FROM b.at)::bigint, extract(epoch FROM t.finished_at)::bigint, t.problem \
         FROM (SELECT 1) one LEFT JOIN backup_state b ON true \
         LEFT JOIN (SELECT finished_at, problem FROM backup_tests WHERE finished_at IS NOT NULL \
           ORDER BY finished_at DESC LIMIT 1) t ON true",
    )
    .fetch_one(db)
    .await?;
    Ok(wire::DatabaseBackup {
        state: row.get(0),
        at: row.get::<Option<i64>, _>(1).map(|s| s as u64),
        tested_at: row.get::<Option<i64>, _>(2).map(|s| s as u64),
        test_problem: row.get(3),
    })
}

/// Asks every target for an answer, all at once, and keeps the results.
pub async fn probe(state: &AppState) -> Res<()> {
    let ask = |at: usize| async move {
        let target = &state.marked[at];
        let asked = async {
            take_into_use(state, at).await?;
            target.probe().await.map_err(e)?;
            space(state, at).await
        };
        match tokio::time::timeout(Duration::from_secs(20), asked).await {
            Ok(Ok(space)) => (None, space),
            Ok(Err(x)) => (Some(x), None),
            Err(_) => (Some("no answer within 20 seconds".to_string()), None),
        }
    };
    let answers = futures::future::join_all((0..state.marked.len()).map(ask)).await;
    for (t, (error, _)) in state.targets.iter().zip(&answers) {
        state.answers.lock().expect("answers").insert(
            t.target_id().into(),
            (std::time::Instant::now(), error.clone()),
        );
    }
    for (t, (error, space)) in state.targets.iter().zip(answers) {
        sqlx::query(
            "INSERT INTO target_health (target_id, answered_at, failing_since, error, total_bytes, free_bytes) \
             VALUES ($1, CASE WHEN $2::text IS NULL THEN now() END, \
                     CASE WHEN $2::text IS NOT NULL THEN now() END, $2, $3, $4) \
             ON CONFLICT (target_id) DO UPDATE SET \
               answered_at = coalesce(EXCLUDED.answered_at, target_health.answered_at), \
               failing_since = CASE WHEN $2::text IS NOT NULL \
                 THEN coalesce(target_health.failing_since, now()) END, \
               error = $2, \
               total_bytes = CASE WHEN $2::text IS NULL THEN $3 ELSE target_health.total_bytes END, \
               free_bytes = CASE WHEN $2::text IS NULL THEN $4 ELSE target_health.free_bytes END",
        )
        .bind(t.target_id())
        .bind(error)
        .bind(space.map(|s| s.total as i64))
        .bind(space.map(|s| s.free as i64))
        .execute(&state.db)
        .await
        .map_err(e)?;
    }
    Ok(())
}

async fn problems(state: &AppState) -> Res<Vec<Problem>> {
    let away = state.alerts.as_ref().map_or(600.0, |a| a.after);
    let percent = state.limits.disk_alert_percent;
    let mut out = Vec::new();
    for (i, t) in state.targets.iter().enumerate() {
        let id = t.target_id();
        let row = sqlx::query(
            "SELECT h.failing_since IS NOT NULL, coalesce(c.lost, 0), \
               extract(epoch FROM now() - coalesce(c.finished_at, h.first_seen))::float8 / 86400, \
               EXISTS (SELECT 1 FROM replica_progress p WHERE p.target_id = $1 \
                 AND p.last_error IS NOT NULL), \
               coalesce(c.unreadable, 0), h.total_bytes, h.free_bytes, \
               (SELECT count(*) FROM missing_objects m WHERE m.target_id = $1 \
                 AND NOT EXISTS (SELECT 1 FROM unexplained_objects u WHERE u.key = m.key)), \
               EXISTS (SELECT 1 FROM missing_objects m WHERE m.target_id = $1), \
               EXISTS (SELECT 1 FROM replica_progress p WHERE p.target_id = $1 \
                 AND p.extra_error IS NOT NULL) \
             FROM (SELECT 1) one LEFT JOIN target_health h ON h.target_id = $1 \
             LEFT JOIN target_checks c ON c.target_id = $1",
        )
        .bind(id)
        .fetch_one(&state.db)
        .await
        .map_err(e)?;
        let failing: bool = row.get::<Option<bool>, _>(0).unwrap_or(false);
        let lost: i64 = row.get(1);
        if failing {
            out.push(Problem {
                key: format!("away:{id}"),
                text: format!(
                    "The storage {id} does not answer.{}",
                    if i == 0 {
                        " It is the main storage: uploads wait."
                    } else {
                        ""
                    }
                ),
                after: away,
            });
        } else if i > 0 && state.takes(i) && row.get::<bool, _>(3) {
            // Objects that no cleanup explained yet have their own message.
            let (missing, known): (i64, bool) = (row.get(7), row.get(8));
            if missing > 0 {
                out.push(Problem {
                    key: format!("incomplete:{id}"),
                    text: format!(
                        "The copy at the storage {id} is not complete: {missing} missing object{} that \
                         no storage has. Everything else is copied.",
                        if missing == 1 { "" } else { "s" }
                    ),
                    after: away * 6.0,
                });
            } else if !known {
                out.push(Problem {
                    key: format!("behind:{id}"),
                    text: format!("New files are not copied to the storage {id}."),
                    after: away * 6.0,
                });
            }
        }
        if let Some(d) = crate::placement::drain_of(state, i)
            .await
            .map_err(|x| x.message)?
        {
            if d.done {
                out.push(Problem {
                    key: format!("drained:{id}"),
                    text: format!(
                        "Everything on the storage {id} has its copies elsewhere now, and they were read \
                         back. Set its state to retired and restart the service."
                    ),
                    after: 0.0,
                });
            } else {
                out.push(Problem {
                    key: format!("drain:{id}"),
                    text: format!(
                        "The storage {id} cannot go yet: {}.",
                        d.why.unwrap_or_default()
                    ),
                    after: 86400.0,
                });
            }
        }
        if !failing && i > 0 && state.takes(i) && row.get::<bool, _>(9) {
            out.push(Problem {
                key: format!("extra:{id}"),
                text: format!("Previews or snapshots are not copied to the storage {id}."),
                after: away * 6.0,
            });
        }
        if let (Some(total), Some(free)) = (row.get(5), row.get(6)) {
            filling(
                &mut out,
                id,
                &format!("the storage {id}"),
                total,
                free,
                percent,
            );
        }
        for (key, text) in crate::quotas::warnings(state, i).await? {
            out.push(Problem {
                key,
                text,
                after: away,
            });
        }
        if lost > 0 && state.takes(i) {
            out.push(Problem {
                key: format!("lost:{id}"),
                text: format!(
                    "{lost} stored objects are missing or damaged at {id}, and no copy has them."
                ),
                after: 0.0,
            });
        }
        let unreadable: i64 = row.get(4);
        if unreadable > 0 {
            out.push(Problem {
                key: format!("unreadable:{id}"),
                text: format!(
                    "{unreadable} stored objects at {id} could not be read or repaired. \
                     The disk may be failing."
                ),
                after: 0.0,
            });
        }
        // Two days late: the check fails each time, or never ended.
        if row
            .get::<Option<f64>, _>(2)
            .is_some_and(|days| days > crate::check::EVERY_DAYS + 2.0)
        {
            out.push(Problem {
                key: format!("unchecked:{id}"),
                text: format!("The weekly check of the storage {id} does not finish."),
                after: 0.0,
            });
        }
    }
    // Backups that are switched off or stand still. The container writes a
    // good state at least once an hour, and needs a while after an update.
    if state.alerts.as_ref().is_some_and(|a| a.database_backup) {
        let row = sqlx::query(
            "SELECT coalesce((SELECT min(created_at) < now() - interval '1 day' FROM vaults), false), \
               (SELECT state FROM backup_state), \
               (SELECT at < now() - interval '1 day' FROM backup_state)",
        )
        .fetch_one(&state.db)
        .await
        .map_err(e)?;
        let (used, now, late): (bool, Option<String>, Option<bool>) =
            (row.get(0), row.get(1), row.get(2));
        let why = match (now.as_deref(), late) {
            (Some("off"), _) => Some((
                "off",
                "The backups of the database are switched off: the server has no valid BACKUP_RECIPIENT.",
                0.0,
            )),
            (None, _) => Some(("never", "The database was never backed up.", 3600.0)),
            (_, Some(true)) => Some(("late", "The database was not backed up for a day.", 3600.0)),
            _ => None,
        };
        if let Some((key, text, after)) = why.filter(|_| used) {
            out.push(Problem {
                key: format!("backup-{key}"),
                text: text.into(),
                after,
            });
        }
    }
    let (backup, unexplained, held) = sqlx::query_as::<_, (Option<Vec<i64>>, i64, i64)>(
        "SELECT (SELECT ARRAY[total_bytes, free_bytes] FROM backup_state \
             WHERE total_bytes IS NOT NULL AND free_bytes IS NOT NULL), \
           (SELECT count(*) FROM unexplained_objects u WHERE NOT EXISTS (SELECT 1 FROM deletion_log d \
             WHERE d.key = u.key AND d.result IN ('deleted', 'absent'))), \
           (SELECT count(*) FROM vault_holds)",
    )
    .fetch_one(&state.db)
    .await
    .map_err(e)?;
    if let Some([total, free]) = backup.as_deref() {
        let what = "the database backups";
        filling(&mut out, "backups", what, *total, *free, percent);
    }
    if unexplained > 0 {
        out.push(Problem {
            key: "unexplained".into(),
            text: format!(
                "{unexplained} stored objects are missing since the database was restored. Files that were \
                 deleted for good after the backup are among them: a new cleanup clears those. What stays \
                 after it is lost."
            ),
            after: 0.0,
        });
    }
    let (short, _) = crate::placement::short(state, None).await?;
    if short > 0 && !state.mixed() {
        out.push(Problem {
            key: "short".into(),
            text: format!(
                "{short} stored object{} fewer than {} copies: no storage takes another one, or none \
                 has the bytes. Files with fewer copies are less safe.",
                if short == 1 { " has" } else { "s have" },
                state.copies()
            ),
            after: away * 6.0,
        });
    }
    if held > 0 {
        out.push(Problem {
            key: "held".into(),
            text: format!(
                "{held} vault{} no change: the history in the storage forks or is not complete. Open the \
                 drive on an owner device; the log of the service says more.",
                if held == 1 { " takes" } else { "s take" }
            ),
            after: 0.0,
        });
    }
    for name in state.stalled() {
        out.push(Problem {
            key: format!("stalled:{name}"),
            text: format!(
                "The background work \"{name}\" of the drive does not go on. Restart the service."
            ),
            after: 0.0,
        });
    }
    // Without a row no restore test was made here yet.
    let row = sqlx::query(
        "SELECT (SELECT problem FROM backup_tests WHERE finished_at IS NOT NULL \
                 ORDER BY finished_at DESC LIMIT 1), \
           coalesce(max(finished_at) FILTER (WHERE problem IS NULL), min(started_at)) \
             < now() - interval '2 days' \
         FROM backup_tests",
    )
    .fetch_one(&state.db)
    .await
    .map_err(e)?;
    if let Some(why) = row.get::<Option<String>, _>(0) {
        out.push(Problem {
            key: "backup-test".into(),
            text: format!("The database backup could not be restored in its daily test: {why}."),
            after: 0.0,
        });
    } else if row.get::<Option<bool>, _>(1).unwrap_or(false) {
        out.push(Problem {
            key: "backup-untested".into(),
            text: "No restore test of the database backup has passed for two days.".into(),
            after: 0.0,
        });
    }
    Ok(out)
}

async fn send(state: &AppState, title: &str, text: &str, urgent: bool) -> Res<()> {
    match &state.alerts {
        Some(a) => post(a, title, text, urgent).await,
        None => Ok(()),
    }
}

async fn post(a: &Alerts, title: &str, text: &str, urgent: bool) -> Res<()> {
    // The address is a secret, so no error may repeat it.
    let r = a
        .http
        .post(&a.url)
        .header("Title", title)
        .header("Priority", if urgent { "high" } else { "default" })
        .header(
            "Tags",
            if urgent {
                "warning"
            } else {
                "white_check_mark"
            },
        )
        .body(text.to_string())
        .send()
        .await
        .map_err(|x| x.without_url().to_string())?;
    if !r.status().is_success() {
        return Err(format!("the alert address answered {}", r.status()));
    }
    Ok(())
}

/// Sends what is new, repeats once a day what lasts, and says when it is
/// over. An alert counts as sent only when it was accepted.
pub async fn tell(state: &AppState) -> Res<()> {
    let now = problems(state).await?;
    let keys: Vec<&str> = now.iter().map(|p| p.key.as_str()).collect();
    for p in &now {
        let due: bool = sqlx::query_scalar(
            "INSERT INTO alerts (key, text) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET text = $2 \
             RETURNING since <= now() - make_interval(secs => $3) \
               AND (sent_at IS NULL OR sent_at < now() - interval '1 day')",
        )
        .bind(&p.key)
        .bind(&p.text)
        .bind(p.after)
        .fetch_one(&state.db)
        .await
        .map_err(e)?;
        if due {
            tracing::warn!("{}", p.text);
            send(state, "Drive: needs attention", &p.text, true).await?;
            sqlx::query("UPDATE alerts SET sent_at = now() WHERE key = $1")
                .bind(&p.key)
                .execute(&state.db)
                .await
                .map_err(e)?;
        }
    }
    let over =
        sqlx::query("SELECT key, text, sent_at IS NOT NULL FROM alerts WHERE key <> ALL($1)")
            .bind(&keys)
            .fetch_all(&state.db)
            .await
            .map_err(e)?;
    for r in over {
        if r.get::<bool, _>(2) {
            let text = format!("No longer the case: {}", r.get::<String, _>(1));
            send(state, "Drive: resolved", &text, false).await?;
        }
        sqlx::query("DELETE FROM alerts WHERE key = $1")
            .bind(r.get::<String, _>(0))
            .execute(&state.db)
            .await
            .map_err(e)?;
    }
    // A repair needs no action, but a disk that damages files does.
    let repaired = sqlx::query(
        "SELECT target_id, repaired, finished_at::text, vanished FROM target_checks \
         WHERE repaired + vanished > 0 AND told_at IS DISTINCT FROM finished_at",
    )
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    for r in repaired {
        let counted = [
            (r.get::<i64, _>(1), "damaged"),
            (r.get::<i64, _>(3), "missing"),
        ];
        let what: Vec<String> = counted
            .iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what} objects"))
            .collect();
        let text = format!(
            "{} at the storage {} were restored from another copy.",
            what.join(" and "),
            r.get::<String, _>(0)
        );
        send(state, "Drive: damage repaired", &text, true).await?;
        sqlx::query(
            "UPDATE target_checks SET told_at = finished_at \
             WHERE target_id = $1 AND finished_at::text = $2",
        )
        .bind(r.get::<String, _>(0))
        .bind(r.get::<String, _>(2))
        .execute(&state.db)
        .await
        .map_err(e)?;
    }
    Ok(())
}

/// The owner sees that alerts arrive, before one is needed.
pub async fn test(alerts: Option<&Alerts>) -> Res<()> {
    post(
        alerts.ok_or("the configuration has no [alerts]")?,
        "Drive: test",
        "Alerts of the drive arrive here.",
        false,
    )
    .await?;
    // A wrong address shows here, not at the first silence.
    if let Some(url) = alerts.and_then(|a| a.heartbeat.as_ref().map(|u| (a, u))) {
        let r = url.0.http.get(url.1).send().await;
        let r = r.map_err(|x| format!("the heartbeat: {}", x.without_url()))?;
        if !r.status().is_success() {
            return Err(format!("the heartbeat address answered {}", r.status()));
        }
    }
    Ok(())
}

const DATABASE: &str =
    "The database of the drive does not accept changes: nothing can be uploaded. \
     Its disk may be full.";

/// The state of the database, in memory: a database that takes no change
/// cannot keep its own alert.
#[derive(Default)]
pub struct Database {
    failing_since: Option<Instant>,
    told: Option<Instant>,
}

impl Database {
    async fn round(&mut self, state: &AppState) -> Res<()> {
        let write = sqlx::query(
            "INSERT INTO service_state (name, value) VALUES ('written', now()::text) \
             ON CONFLICT (name) DO UPDATE SET value = excluded.value",
        )
        .execute(&state.db);
        let problem = match tokio::time::timeout(Duration::from_secs(20), write).await {
            Ok(Ok(_)) => None,
            Ok(Err(x)) => Some(x.to_string()),
            Err(_) => Some("no answer within 20 seconds".into()),
        };
        let Some(problem) = problem else {
            self.failing_since = None;
            if self.told.is_some() {
                let text = format!("No longer the case: {DATABASE}");
                send(state, "Drive: resolved", &text, false).await?;
                self.told = None;
            }
            return Ok(());
        };
        tracing::error!("the database: {problem}");
        let since = *self.failing_since.get_or_insert_with(Instant::now);
        let after = state.alerts.as_ref().map_or(600.0, |a| a.after);
        let day = Duration::from_secs(86400);
        if since.elapsed().as_secs_f64() >= after && self.told.is_none_or(|t| t.elapsed() >= day) {
            send(state, "Drive: needs attention", DATABASE, true).await?;
            self.told = Some(Instant::now());
        }
        Ok(())
    }
}

/// The time between two signs of life. It is shorter than the time that a
/// target may be away before a message.
fn heartbeat_every(a: &Alerts) -> Duration {
    Duration::from_secs_f64((a.after / 2.0).clamp(1.0, 300.0))
}

/// Gives a sign of life when one is due and the database and the main
/// storage work. Without them there is silence, which the watcher outside
/// turns into a message.
async fn heartbeat(state: &AppState, database: &Database, last: &mut Option<Instant>) -> Res<()> {
    let Some(a) = &state.alerts else {
        return Ok(());
    };
    let Some(url) = &a.heartbeat else {
        return Ok(());
    };
    let main = state.primary().target_id();
    let answers = state.answers.lock().expect("answers").get(main).cloned();
    let works =
        database.failing_since.is_none() && answers.is_some_and(|(_, error)| error.is_none());
    if !works || last.is_some_and(|t| t.elapsed() < heartbeat_every(a)) {
        return Ok(());
    }
    let r = a
        .http
        .get(url)
        .send()
        .await
        .map_err(|x| x.without_url().to_string())?;
    if !r.status().is_success() {
        return Err(format!("the address answered {}", r.status()));
    }
    *last = Some(Instant::now());
    Ok(())
}

/// Looks at everything once and tells what is due.
pub async fn round(state: &AppState, database: &mut Database) {
    if let Err(x) = database.round(state).await {
        tracing::warn!("alerts: {x}");
    }
    if let Err(x) = probe(state).await {
        tracing::warn!("health of the targets: {x}");
    }
    if state.alerts.is_some() {
        if let Err(x) = tell(state).await {
            tracing::warn!("alerts: {x}");
        }
    }
}

pub async fn worker(state: SharedState) {
    let every = state
        .alerts
        .as_ref()
        .map_or(60.0, |a| (a.after / 10.0).clamp(1.0, 60.0));
    let mut database = Database::default();
    let mut beat = None;
    loop {
        state.begin_round("health");
        round(&state, &mut database).await;
        if let Err(x) = heartbeat(&state, &database, &mut beat).await {
            tracing::warn!("sign of life: {x}");
        }
        tokio::time::sleep(Duration::from_secs_f64(every)).await;
    }
}
