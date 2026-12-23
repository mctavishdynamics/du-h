//! Watches the targets and tells the owner when something needs attention:
//! a target that cannot be reached, a copy that stays behind, an object that
//! no target has. The state of each target is in the database, so that
//! clients show what an alert says. An alert names a target and a count,
//! never a vault, a file or a key.

use std::time::Duration;

use sqlx::Row;

use crate::{AppState, SharedState};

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

/// Asks every target for an answer and keeps the result.
pub async fn probe(state: &AppState) -> Res<()> {
    for t in &state.targets {
        let answer =
            tokio::time::timeout(Duration::from_secs(20), t.stat("archive/health-probe")).await;
        let error = match answer {
            Ok(Ok(_)) => None,
            Ok(Err(x)) => Some(x.to_string()),
            Err(_) => Some("no answer within 20 seconds".into()),
        };
        sqlx::query(
            "INSERT INTO target_health (target_id, answered_at, failing_since, error) \
             VALUES ($1, CASE WHEN $2::text IS NULL THEN now() END, \
                     CASE WHEN $2::text IS NOT NULL THEN now() END, $2) \
             ON CONFLICT (target_id) DO UPDATE SET \
               answered_at = coalesce(EXCLUDED.answered_at, target_health.answered_at), \
               failing_since = CASE WHEN $2::text IS NOT NULL \
                 THEN coalesce(target_health.failing_since, now()) END, \
               error = $2",
        )
        .bind(t.target_id())
        .bind(error)
        .execute(&state.db)
        .await
        .map_err(e)?;
    }
    Ok(())
}

async fn problems(state: &AppState) -> Res<Vec<Problem>> {
    let away = state.alerts.as_ref().map_or(600.0, |a| a.after);
    let mut out = Vec::new();
    for (i, t) in state.targets.iter().enumerate() {
        let id = t.target_id();
        let row = sqlx::query(
            "SELECT h.failing_since IS NOT NULL, coalesce(c.lost, 0), \
               extract(epoch FROM now() - c.finished_at)::float8 / 86400, \
               EXISTS (SELECT 1 FROM replica_progress p WHERE p.target_id = $1 \
                 AND p.last_error IS NOT NULL) \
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
        } else if i > 0 && row.get::<bool, _>(3) {
            out.push(Problem {
                key: format!("behind:{id}"),
                text: format!("New files are not copied to the storage {id}."),
                after: away * 6.0,
            });
        }
        if lost > 0 {
            out.push(Problem {
                key: format!("lost:{id}"),
                text: format!(
                    "{lost} stored objects are missing or damaged at {id}, and no copy has them."
                ),
                after: 0.0,
            });
        }
        // Two days late: the check fails each time, or the target is empty.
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
    let Some(a) = &state.alerts else {
        return Ok(());
    };
    // The address is a secret, so no error may repeat it.
    let r = state
        .oidc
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
        "SELECT target_id, repaired, finished_at::text FROM target_checks \
         WHERE repaired > 0 AND told_at IS DISTINCT FROM finished_at",
    )
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    for r in repaired {
        let text = format!(
            "{} damaged objects at the storage {} were repaired from another copy.",
            r.get::<i64, _>(1),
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
pub async fn test(state: &AppState) -> Res<()> {
    if state.alerts.is_none() {
        return Err("the configuration has no [alerts]".into());
    }
    send(
        state,
        "Drive: test",
        "Alerts of the drive arrive here.",
        false,
    )
    .await
}

pub async fn worker(state: SharedState) {
    let every = state
        .alerts
        .as_ref()
        .map_or(60.0, |a| (a.after / 10.0).clamp(1.0, 60.0));
    loop {
        if let Err(x) = probe(&state).await {
            tracing::warn!("health of the targets: {x}");
        }
        if state.alerts.is_some() {
            if let Err(x) = tell(&state).await {
                tracing::warn!("alerts: {x}");
            }
        }
        tokio::time::sleep(Duration::from_secs_f64(every)).await;
    }
}
