//! Numbers for the operator, in the text format of Prometheus, on an address
//! of their own. A label is the identifier of a target from the
//! configuration, a direction, a state or a status, and never anything of a
//! vault, an account, a device, a file or an object.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use sqlx::Row;

use crate::{AppState, SharedState};

/// How long one look at the database serves all who ask.
const KEEP: Duration = Duration::from_secs(10);

/// Answers of the service by the class of their status.
#[derive(Default)]
pub struct Requests {
    good: AtomicU64,
    refused: AtomicU64,
    throttled: AtomicU64,
    failed: AtomicU64,
}

impl Requests {
    pub(crate) fn shown(&self) -> serde_json::Value {
        let n = |a: &AtomicU64| a.load(Ordering::Relaxed);
        serde_json::json!({
            "good": n(&self.good), "refused": n(&self.refused),
            "throttled": n(&self.throttled), "failed": n(&self.failed),
        })
    }
}

pub(crate) async fn count(
    State(state): State<SharedState>,
    request: Request,
    next: Next,
) -> Response {
    let r = next.run(request).await;
    let c = &state.requests;
    let which = match r.status().as_u16() {
        429 => &c.throttled,
        400..=499 => &c.refused,
        500..=599 => &c.failed,
        _ => &c.good,
    };
    which.fetch_add(1, Ordering::Relaxed);
    r
}

/// What went through a target since the start of the service.
#[derive(Default)]
pub struct Traffic {
    pub read: AtomicU64,
    pub written: AtomicU64,
    pub operations: AtomicU64,
    pub failures: AtomicU64,
}

struct Page(String);

impl Page {
    fn head(&mut self, name: &str, kind: &str, help: &str) {
        let _ = writeln!(
            self.0,
            "# HELP drive_{name} {help}\n# TYPE drive_{name} {kind}"
        );
    }

    /// One value. A number that is not known is left out, never shown as 0.
    fn value(&mut self, name: &str, labels: &[(&str, &str)], v: Option<f64>) {
        let Some(v) = v else { return };
        let labels: Vec<String> = labels
            .iter()
            .map(|(k, v)| {
                let v = v.replace('\\', "\\\\").replace('"', "\\\"");
                format!("{k}=\"{}\"", v.replace('\n', "\\n"))
            })
            .collect();
        let labels = match labels.is_empty() {
            true => String::new(),
            false => format!("{{{}}}", labels.join(",")),
        };
        let _ = writeln!(self.0, "drive_{name}{labels} {v}");
    }

    fn one(&mut self, name: &str, kind: &str, help: &str, v: Option<f64>) {
        self.head(name, kind, help);
        self.value(name, &[], v);
    }
}

/// Columns of a query with one row for each target, as floating numbers.
type Columns = [(&'static str, &'static str)];

const TARGET: &Columns = &[
    ("target_up", "1 while the target answers"),
    ("target_disk_bytes", "Size of the disk of the target, or the capacity that the operator set"),
    ("target_free_bytes", "Free bytes of it"),
    ("target_stored_bytes", "Bytes of verified copies at the target"),
    ("target_stored_objects", "Verified copies at the target"),
    ("target_check_age_seconds", "Time since the last complete check of the target"),
    ("target_check_lost_objects", "Objects without a good copy at the last check"),
    ("target_check_unreadable_objects", "Objects that the last check could not read"),
    ("target_missing_objects", "Objects that the target lacks and no other can give"),
    ("target_lag_revisions", "Revisions that the target is behind, of the vault that is furthest behind"),
    ("target_lag_seconds", "Age of the oldest revision that the target does not cover"),
    ("target_confirmed_lag_revisions", "Revisions since the last independent check of a device, of the vault that is furthest behind"),
    ("target_confirmed_age_seconds", "Time since the oldest last independent check of a vault"),
];

/// The first eight columns are of the target, the others over all vaults.
const TARGET_SQL: &str = "\
    WITH heads AS (SELECT vault_id, max(number) AS head FROM revisions \
        WHERE state = 'visible' GROUP BY vault_id), \
      behind AS (SELECT h.vault_id, h.head, coalesce(p.covered, 0) AS covered, \
          p.confirmed_number, p.confirmed_at \
        FROM heads h LEFT JOIN replica_progress p ON p.vault_id = h.vault_id AND p.target_id = $1) \
    SELECT (h.failing_since IS NULL AND h.answered_at IS NOT NULL)::int::float8, \
      h.total_bytes::float8, h.free_bytes::float8, \
      coalesce(u.bytes, 0)::float8, coalesce(u.objects, 0)::float8, \
      extract(epoch FROM now() - c.finished_at)::float8, c.lost::float8, c.unreadable::float8, \
      (SELECT count(*) FROM missing_objects m WHERE m.target_id = $1)::float8, \
      CASE WHEN $2 THEN 0 ELSE (SELECT coalesce(max(head - covered), 0) FROM behind) END::float8, \
      CASE WHEN $2 THEN 0 ELSE coalesce((SELECT extract(epoch FROM now() - min(r.visible_at)) \
        FROM behind b JOIN revisions r ON r.vault_id = b.vault_id AND r.number = b.covered + 1 \
        WHERE b.covered < b.head), 0) END::float8, \
      (SELECT max(head - coalesce(confirmed_number, 0)) FROM behind)::float8, \
      (SELECT extract(epoch FROM now() - min(confirmed_at)) FROM behind)::float8 \
    FROM (SELECT 1) one LEFT JOIN target_health h ON h.target_id = $1 \
      LEFT JOIN target_usage u ON u.target_id = $1 \
      LEFT JOIN target_checks c ON c.target_id = $1";

const WHOLE: &Columns = &[
    (
        "export_waiting_revisions",
        "Accepted revisions that are not in the recovery storage yet",
    ),
    ("export_lag_seconds", "Age of the oldest of them"),
    ("jobs_open", "Processing jobs that wait for a worker"),
    ("jobs_leased", "Processing jobs that a worker has"),
    ("job_age_seconds", "Age of the oldest job that is not done"),
    (
        "preview_median_seconds",
        "Time from a new version to its first preview, median of the last day",
    ),
    ("preview_slow_seconds", "The same for the slowest twentieth"),
    (
        "database_backup_age_seconds",
        "Time since the backup of the database gave a sign of life",
    ),
    (
        "restore_test_age_seconds",
        "Time since the last restore test of the database that ended well",
    ),
    (
        "restore_tests_failed",
        "Restore tests of the database that failed since the last one that ended well",
    ),
    ("problems", "What the owner is or will be told of now"),
    ("uploads_open", "Uploads that are not finished"),
];

const WHOLE_SQL: &str = "\
    WITH previews AS (SELECT extract(epoch FROM min(s.published_at) - r.visible_at)::float8 AS took \
        FROM sidecars s JOIN manifests m ON m.vault_id = s.vault_id AND m.version_id = s.source_version \
        JOIN revisions r ON r.vault_id = m.vault_id AND r.number = m.number \
        WHERE r.visible_at > now() - interval '1 day' \
        GROUP BY s.vault_id, s.source_version, r.visible_at), \
      good AS (SELECT max(finished_at) AS at FROM backup_tests \
        WHERE problem IS NULL AND finished_at IS NOT NULL) \
    SELECT (SELECT count(*) FROM revisions WHERE state <> 'visible')::float8, \
      coalesce((SELECT extract(epoch FROM now() - min(accepted_at)) FROM revisions \
        WHERE state <> 'visible'), 0)::float8, \
      (SELECT count(*) FROM jobs WHERE state = 'open')::float8, \
      (SELECT count(*) FROM jobs WHERE state = 'leased')::float8, \
      coalesce((SELECT extract(epoch FROM now() - min(created_at)) FROM jobs \
        WHERE state IN ('open', 'leased')), 0)::float8, \
      (SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY greatest(took, 0)) FROM previews), \
      (SELECT percentile_cont(0.95) WITHIN GROUP (ORDER BY greatest(took, 0)) FROM previews), \
      (SELECT extract(epoch FROM now() - at) FROM backup_state WHERE state <> 'off')::float8, \
      (SELECT extract(epoch FROM now() - at) FROM good)::float8, \
      (SELECT count(*) FROM backup_tests WHERE problem IS NOT NULL \
        AND started_at > coalesce((SELECT at FROM good), '-infinity'))::float8, \
      (SELECT count(*) FROM alerts)::float8, \
      (SELECT count(*) FROM upload_sessions WHERE state = 'open')::float8";

async fn page(state: &AppState) -> Result<String, String> {
    let e = |e: sqlx::Error| e.to_string();
    let mut p = Page(String::new());
    let n = |a: &AtomicU64| Some(a.load(Ordering::Relaxed) as f64);
    p.head(
        "requests_total",
        "counter",
        "Answers since the start; throttled is a client that was told to come later",
    );
    let r = &state.requests;
    for (what, count) in [
        ("good", &r.good),
        ("refused", &r.refused),
        ("throttled", &r.throttled),
        ("failed", &r.failed),
    ] {
        p.value("requests_total", &[("result", what)], n(count));
    }
    p.head(
        "target_bytes_total",
        "counter",
        "Bytes that went to and came from a target since the start",
    );
    for t in &state.marked {
        let id = ("target", t.id());
        let c = &t.traffic;
        p.value(
            "target_bytes_total",
            &[id, ("direction", "read")],
            n(&c.read),
        );
        p.value(
            "target_bytes_total",
            &[id, ("direction", "written")],
            n(&c.written),
        );
    }
    p.head(
        "target_operations_total",
        "counter",
        "Operations at a target since the start",
    );
    for t in &state.marked {
        let id = ("target", t.id());
        p.value("target_operations_total", &[id], n(&t.traffic.operations));
    }
    p.head(
        "target_failures_total",
        "counter",
        "Operations at a target that failed",
    );
    for t in &state.marked {
        let id = ("target", t.id());
        p.value("target_failures_total", &[id], n(&t.traffic.failures));
    }
    p.head(
        "target_throttled_total",
        "counter",
        "Operations that failed because the provider asked to slow down, after repeats",
    );
    for t in &state.marked {
        let id = ("target", t.id());
        p.value(
            "target_throttled_total",
            &[id],
            Some(t.bare().throttled() as f64),
        );
    }

    let mut rows = Vec::new();
    for (at, t) in state.marked.iter().enumerate() {
        let row = sqlx::query(TARGET_SQL)
            .bind(t.id())
            .bind(at == 0)
            .fetch_one(&state.db)
            .await
            .map_err(e)?;
        rows.push((at, t.id().to_string(), row));
    }
    for (i, (name, help)) in TARGET.iter().enumerate() {
        p.head(name, "gauge", help);
        for (_, id, row) in &rows {
            p.value(name, &[("target", id)], row.get(i));
        }
    }
    p.head(
        "target_room_used_bytes",
        "gauge",
        "Use of a room that the operator set on a disk",
    );
    let mut limits = Vec::new();
    for (at, id, _) in &rows {
        for q in crate::quotas::shown(state, *at).await? {
            let labels = [("target", id.as_str()), ("room", q.kind.as_str())];
            p.value("target_room_used_bytes", &labels, Some(q.used_bytes as f64));
            limits.push((id.clone(), q));
        }
    }
    p.head("target_room_limit_bytes", "gauge", "The size of that room");
    for (id, q) in &limits {
        let labels = [("target", id.as_str()), ("room", q.kind.as_str())];
        p.value(
            "target_room_limit_bytes",
            &labels,
            Some(q.limit_bytes as f64),
        );
    }
    let row = sqlx::query(WHOLE_SQL)
        .fetch_one(&state.db)
        .await
        .map_err(e)?;
    for (i, (name, help)) in WHOLE.iter().enumerate() {
        p.one(name, "gauge", help, row.get(i));
    }
    Ok(p.0)
}

/// Serves the numbers at `/metrics` and nothing else. An address that cannot
/// be used is logged and tried again: files matter more than numbers.
pub(crate) async fn serve(state: SharedState, listen: String) {
    type Kept = tokio::sync::Mutex<Option<(Instant, String)>>;
    let kept: Arc<Kept> = Default::default();
    let app = Router::new().route(
        "/metrics",
        get(move || {
            let (state, kept) = (state.clone(), kept.clone());
            async move {
                let mut kept = kept.lock().await;
                let fresh = |k: &&(Instant, String)| k.0.elapsed() < KEEP;
                let text = match kept.as_ref().filter(fresh) {
                    Some((_, text)) => text.clone(),
                    None => match page(&state).await {
                        Ok(text) => {
                            *kept = Some((Instant::now(), text.clone()));
                            text
                        }
                        Err(e) => {
                            tracing::warn!("metrics: {e}");
                            return Err(axum::http::StatusCode::SERVICE_UNAVAILABLE);
                        }
                    },
                };
                let kind = "text/plain; version=0.0.4; charset=utf-8";
                Ok(([("content-type", kind)], text))
            }
        }),
    );
    loop {
        match tokio::net::TcpListener::bind(&listen).await {
            Ok(l) => {
                tracing::info!("metrics on {listen}");
                if let Err(e) = axum::serve(l, app.clone()).await {
                    tracing::error!("metrics: {e}");
                }
            }
            Err(e) => tracing::error!("metrics cannot listen on {listen}: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}
