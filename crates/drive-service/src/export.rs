//! The export of accepted revisions into every recovery root, and the
//! advance of the online index to visible. An export writes the exact
//! accepted bytes under the key fixed at acceptance, reads them back and
//! checks them; a stale exporter can only repeat identical bytes.

use std::time::Duration;

use bytes::Bytes;
use drive_archive::model::Revision;
use drive_archive::{layout, Digest, Id};
use sqlx::Row;

use crate::storage::verify_read_back;
use crate::{fault, AppState, SharedState};

/// How long an exporter holds the lease of one job.
const LEASE_SECONDS: f64 = 60.0;

/// Digests as a parameter of a query.
pub(crate) fn digest_list(digests: &[Digest]) -> Vec<Vec<u8>> {
    digests.iter().map(|d| d.0.to_vec()).collect()
}

/// Exports every revision that has a job, then advances visibility. It
/// returns the number of revisions exported.
pub async fn run_once(state: &AppState) -> Result<usize, String> {
    let mut exported = 0;
    loop {
        // Take the oldest job whose lease is free, with a new lease epoch.
        // A revision that waits for the storage of its customer keeps nobody
        // else waiting.
        let job = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE export_jobs SET lease_epoch = lease_epoch + 1, \
             lease_until = now() + make_interval(secs => $1), attempts = attempts + 1 \
             WHERE (vault_id, number) = (SELECT vault_id, number FROM export_jobs \
               WHERE (lease_until IS NULL OR lease_until < now()) AND NOT {} \
               ORDER BY vault_id, number LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING vault_id, number, lease_epoch",
            crate::customer::WAITS
        )))
        .bind(LEASE_SECONDS)
        .fetch_optional(&state.db)
        .await
        .map_err(|e| e.to_string())?;
        let Some(job) = job else { break };
        let vault = Id::from_slice(&job.get::<Vec<u8>, _>(0)).map_err(|e| e.message)?;
        let number: i64 = job.get(1);
        let epoch: i64 = job.get(2);
        match export_one(state, vault, number).await {
            Ok(()) => {
                fault::point("after-export");
                // The lease epoch fences a stale exporter.
                let mut tx = state.db.begin().await.map_err(|e| e.to_string())?;
                let mine = sqlx::query(
                    "DELETE FROM export_jobs WHERE vault_id = $1 AND number = $2 AND lease_epoch = $3",
                )
                .bind(vault.0.as_slice())
                .bind(number)
                .bind(epoch)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?
                .rows_affected();
                if mine == 1 {
                    sqlx::query(
                        "UPDATE revisions SET state = 'exported', exported_at = now() \
                         WHERE vault_id = $1 AND number = $2 AND state = 'accepted'",
                    )
                    .bind(vault.0.as_slice())
                    .bind(number)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
                }
                tx.commit().await.map_err(|e| e.to_string())?;
                exported += 1;
            }
            Err(e) => {
                tracing::warn!("export of revision {number} of vault {vault}: {e}");
                sqlx::query(
                    "UPDATE export_jobs SET last_error = $3, \
                     lease_until = now() + make_interval(secs => least(300, power(2, least(attempts, 9)))) \
                     WHERE vault_id = $1 AND number = $2 AND lease_epoch = $4",
                )
                .bind(vault.0.as_slice())
                .bind(number)
                .bind(&e)
                .bind(epoch)
                .execute(&state.db)
                .await
                .map_err(|e| e.to_string())?;
                // Later revisions of this vault wait for this one.
                break;
            }
        }
    }
    advance_visible(state).await?;
    Ok(exported)
}

/// Writes one accepted revision, and the bootstrap with revision 1, to
/// every recovery root, and checks each by a read back.
async fn export_one(state: &AppState, vault: Id, number: i64) -> Result<(), String> {
    let row = sqlx::query(
        "SELECT r.bytes, r.digest, r.record_key, v.bootstrap, v.bootstrap_digest \
         FROM revisions r JOIN vaults v ON v.vault_id = r.vault_id \
         WHERE r.vault_id = $1 AND r.number = $2",
    )
    .bind(vault.0.as_slice())
    .bind(number)
    .fetch_one(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    let bytes: Vec<u8> = row.get(0);
    let digest = Digest::from_slice(&row.get::<Vec<u8>, _>(1)).map_err(|e| e.message)?;
    let key: String = row.get(2);
    let bootstrap: Vec<u8> = row.get(3);
    let bootstrap_digest = Digest::from_slice(&row.get::<Vec<u8>, _>(4)).map_err(|e| e.message)?;
    if Digest::of(&bytes) != digest {
        return Err("the stored revision does not match its digest".into());
    }
    // The export binds what the revision needs: its manifests are stored.
    let opened = Revision::open(&bytes).map_err(|e| e.message)?;
    let needed = &opened.revision.manifest_digests;
    let stored: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT digest FROM manifests WHERE vault_id = $1 AND digest = ANY($2)")
            .bind(vault.0.as_slice())
            .bind(digest_list(needed))
            .fetch_all(&state.db)
            .await
            .map_err(|e| e.to_string())?;
    let stored: std::collections::HashSet<Vec<u8>> = stored.into_iter().collect();
    if let Some(d) = needed.iter().find(|d| !stored.contains(d.0.as_slice())) {
        return Err(format!(
            "manifest {} of the revision is not stored",
            d.short()
        ));
    }
    for target in &state.roots {
        if number == 1 {
            let bkey = layout::bootstrap_key(&vault);
            target
                .write_new(&bkey, Bytes::from(bootstrap.clone()))
                .await
                .map_err(|e| format!("target {}: bootstrap: {e}", target.target_id()))?;
            if !verify_read_back(
                target.as_ref(),
                &bkey,
                bootstrap.len() as u64,
                &bootstrap_digest,
            )
            .await
            .map_err(|e| e.to_string())?
            {
                return Err(format!(
                    "target {}: the bootstrap did not read back",
                    target.target_id()
                ));
            }
        }
        fault::point("before-export");
        target
            .write_new(&key, Bytes::from(bytes.clone()))
            .await
            .map_err(|e| format!("target {}: {e}", target.target_id()))?;
        if !verify_read_back(target.as_ref(), &key, bytes.len() as u64, &digest)
            .await
            .map_err(|e| e.to_string())?
        {
            return Err(format!(
                "target {}: the revision did not read back",
                target.target_id()
            ));
        }
        if target.target_id() == state.primary().target_id() {
            // The replicator lists the copies elsewhere, after their objects.
            let length = bytes.len() as u64;
            crate::replicate::record(state, target.target_id(), vault, &key, length, &digest)
                .await?;
        }
    }
    Ok(())
}

/// Marks exported revisions visible in order, with their manifests.
async fn advance_visible(state: &AppState) -> Result<(), String> {
    loop {
        let rows = sqlx::query(
            "SELECT r.vault_id, r.number, r.bytes FROM revisions r WHERE r.state = 'exported' \
             AND r.number = 1 + coalesce((SELECT max(number) FROM revisions v \
               WHERE v.vault_id = r.vault_id AND v.state = 'visible'), 0)",
        )
        .fetch_all(&state.db)
        .await
        .map_err(|e| e.to_string())?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            let vault: Vec<u8> = row.get(0);
            let number: i64 = row.get(1);
            let bytes: Vec<u8> = row.get(2);
            let opened = Revision::open(&bytes).map_err(|e| e.message)?;
            fault::point("before-visible");
            let mut tx = state.db.begin().await.map_err(|e| e.to_string())?;
            // Their upload sessions are over: they reserve nothing and the
            // staging cleanup never looks at them again.
            let digests = digest_list(&opened.revision.manifest_digests);
            sqlx::query(
                "UPDATE manifests SET number = $3 WHERE vault_id = $1 AND digest = ANY($2) \
                 AND NOT visible",
            )
            .bind(&vault)
            .bind(&digests)
            .bind(number)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            for sql in [
                "UPDATE manifests SET visible = true WHERE vault_id = $1 AND digest = ANY($2)",
                "UPDATE upload_sessions SET state = 'committed' WHERE state <> 'committed' \
                 AND session_id IN (SELECT session_id FROM manifests \
                   WHERE vault_id = $1 AND digest = ANY($2))",
            ] {
                sqlx::query(sql)
                    .bind(&vault)
                    .bind(&digests)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            sqlx::query(
                "UPDATE revisions SET state = 'visible', visible_at = now() \
                 WHERE vault_id = $1 AND number = $2 AND state = 'exported'",
            )
            .bind(&vault)
            .bind(number)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            tx.commit().await.map_err(|e| e.to_string())?;
            state.visible_notify.notify_waiters();
        }
    }
}

/// At start, before any write: the storage record wins. Every accepted or
/// exported revision whose exact bytes are in every recovery root becomes
/// exported, and the index advances to visible. The rest keeps its job.
pub async fn reconcile(state: &AppState) -> Result<(), String> {
    let rows = sqlx::query(
        "SELECT vault_id, number, digest, record_key, length(bytes) FROM revisions \
         WHERE state = 'accepted' ORDER BY vault_id, number",
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    for row in rows {
        let vault: Vec<u8> = row.get(0);
        let number: i64 = row.get(1);
        let digest = Digest::from_slice(&row.get::<Vec<u8>, _>(2)).map_err(|e| e.message)?;
        let key: String = row.get(3);
        let len: i32 = row.get(4);
        let mut everywhere = true;
        for (i, target) in state.roots.iter().enumerate() {
            match verify_read_back(target.as_ref(), &key, len as u64, &digest).await {
                Ok(there) => everywhere &= there,
                Err(e) if i == 0 => return Err(e.to_string()),
                // The exporter waits for a root that is away.
                Err(e) => {
                    tracing::warn!("revision {number} waits for a recovery root: {e}");
                    everywhere = false;
                }
            }
        }
        if everywhere && number > 1 || everywhere && bootstrap_everywhere(state, &vault).await? {
            let mut tx = state.db.begin().await.map_err(|e| e.to_string())?;
            sqlx::query("DELETE FROM export_jobs WHERE vault_id = $1 AND number = $2")
                .bind(&vault)
                .bind(number)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
            sqlx::query(
                "UPDATE revisions SET state = 'exported', exported_at = now() \
                 WHERE vault_id = $1 AND number = $2",
            )
            .bind(&vault)
            .bind(number)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            tx.commit().await.map_err(|e| e.to_string())?;
        }
    }
    // A lease of a process that died is free again.
    sqlx::query("UPDATE export_jobs SET lease_until = NULL")
        .execute(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    advance_visible(state).await
}

async fn bootstrap_everywhere(state: &AppState, vault: &[u8]) -> Result<bool, String> {
    let row = sqlx::query("SELECT bootstrap, bootstrap_digest FROM vaults WHERE vault_id = $1")
        .bind(vault)
        .fetch_one(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let bytes: Vec<u8> = row.get(0);
    let digest = Digest::from_slice(&row.get::<Vec<u8>, _>(1)).map_err(|e| e.message)?;
    let id = Id::from_slice(vault).map_err(|e| e.message)?;
    for (i, target) in state.roots.iter().enumerate() {
        let key = layout::bootstrap_key(&id);
        match verify_read_back(target.as_ref(), &key, bytes.len() as u64, &digest).await {
            Ok(true) => {}
            Err(e) if i == 0 => return Err(e.to_string()),
            Ok(false) | Err(_) => return Ok(false),
        }
    }
    Ok(true)
}

/// Upload sessions without activity for the paused upload grace expire.
async fn expire_sessions(state: &AppState) -> Result<(), String> {
    sqlx::query(
        "UPDATE upload_sessions SET state = 'expired' WHERE state = 'open' \
         AND last_activity < now() - make_interval(days => $1)",
    )
    .bind(state.limits.paused_upload_grace_days as i32)
    .execute(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    // By then nobody waits for a download that failed or was never finished.
    sqlx::query("DELETE FROM fetches WHERE last_activity < now() - make_interval(days => $1)")
        .bind(state.limits.paused_upload_grace_days as i32)
        .execute(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The background work of the service, in the same process: export jobs
/// on notice and every second, and session expiry.
pub async fn worker(state: SharedState) {
    let mut ticks = 0u64;
    loop {
        state.begin_round("export");
        if let Err(e) = run_once(&state).await {
            tracing::warn!("export: {e}");
        }
        if ticks.is_multiple_of(3600) {
            if let Err(e) = expire_sessions(&state).await {
                tracing::warn!("session expiry: {e}");
            }
        }
        ticks += 1;
        tokio::select! {
            _ = state.export_notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}
