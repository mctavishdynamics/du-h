//! After the operator restored PostgreSQL from a backup, the storage roots
//! can hold more history than the database. Before the service accepts any
//! write it reads their records and takes in every signed revision that
//! follows its latest one, by the same checks as a commit
//! (HistoryContinuation.serviceRestore). A service that went on from the old
//! head instead would fork the history of every vault.

use std::collections::{BTreeMap, BTreeSet};

use drive_archive::encoding::MAX_RECORD_BYTES;
use drive_archive::model::{
    caps, Checkpoint, KeyEnvelopeRecord, Manifest, OpenedManifest, OpenedRevision, Revision,
    Sidecar, Snapshot,
};
use drive_archive::record::{self, RecordType};
use drive_archive::{layout, Digest, Id};

use crate::records::owns_key;
use crate::storage::StorageAdapter;
use crate::vaults::{give_up, VaultIndex};
use crate::AppState;

type Res<T> = Result<T, String>;

const PAGE: usize = 1000;

/// Larger than the leases that one job sees between two backups.
const FENCE: i64 = 1000;

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

/// The records of one vault that the database does not know.
#[derive(Default)]
struct Found {
    revisions: BTreeMap<Digest, (OpenedRevision, Vec<u8>, String)>,
    manifests: BTreeMap<Digest, (OpenedManifest, u64, String)>,
    /// Snapshots, checkpoints and key envelopes.
    extra: BTreeMap<Digest, (Vec<u8>, String)>,
}

pub async fn reconcile(state: &AppState) -> Res<()> {
    let mut adopted = 0;
    let vaults: Vec<Vec<u8>> = sqlx::query_scalar("SELECT vault_id FROM vaults ORDER BY vault_id")
        .fetch_all(&state.db)
        .await
        .map_err(e)?;
    let mut known = BTreeSet::new();
    for v in vaults {
        let vault = Id::from_slice(&v).map_err(|x| x.message)?;
        known.insert(layout::bootstrap_key(&vault));
        let n = one_vault(state, vault)
            .await
            .map_err(|x| format!("vault {vault}: {x}"))?;
        if n > 0 {
            tracing::warn!("vault {vault}: took in {n} revisions that only storage held");
        }
        adopted += n;
    }
    // The account of a vault is not in storage, so an operator decides.
    for key in list(state.primary().as_ref(), layout::BOOTSTRAP_PREFIX).await? {
        if !known.contains(&key) {
            tracing::warn!("storage holds {key}, a vault that this database does not know");
        }
    }
    if new_timeline(state).await? || adopted > 0 {
        fence(state).await?;
    }
    Ok(())
}

async fn list(target: &dyn StorageAdapter, prefix: &str) -> Res<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    loop {
        let page = target
            .list_for_recovery(prefix, out.last().map(String::as_str), PAGE)
            .await
            .map_err(|x| format!("target {}: {x}", target.target_id()))?;
        let last = page.len() < PAGE;
        out.extend(page);
        if last {
            return Ok(out);
        }
    }
}

async fn one_vault(state: &AppState, vault: Id) -> Res<u64> {
    let known: BTreeSet<String> = sqlx::query_scalar(
        "SELECT record_key FROM revisions WHERE vault_id = $1 \
         UNION SELECT record_key FROM abandoned_revisions WHERE vault_id = $1 \
         UNION SELECT record_key FROM manifests WHERE vault_id = $1 \
         UNION SELECT record_key FROM extra_records WHERE vault_id = $1",
    )
    .bind(vault.0.as_slice())
    .fetch_all(&state.db)
    .await
    .map_err(e)?
    .into_iter()
    .collect();
    let head: Option<String> = sqlx::query_scalar(
        "SELECT record_key FROM revisions WHERE vault_id = $1 AND state = 'visible' \
         ORDER BY number DESC LIMIT 1",
    )
    .bind(vault.0.as_slice())
    .fetch_optional(&state.db)
    .await
    .map_err(e)?;
    let mut found = Found::default();
    let mut whole = true;
    for (i, root) in state.roots.iter().enumerate() {
        let keys = match list(root.as_ref(), &layout::records_prefix(&vault)).await {
            Ok(k) => k,
            // An export writes the primary first, so a primary that holds
            // the head of the database holds all that the others can.
            Err(x) if i > 0 && whole => {
                tracing::warn!("the restore check skips a root: {x}");
                continue;
            }
            Err(x) => return Err(x),
        };
        if i == 0 {
            whole = head.as_ref().is_none_or(|h| keys.contains(h));
        }
        for key in keys {
            if !known.contains(&key) {
                look(root.as_ref(), vault, key, &mut found).await?;
            }
        }
    }
    let Some(mut index) = VaultIndex::load(&state.db, vault)
        .await
        .map_err(|x| format!("{x:?}"))?
    else {
        return Ok(0);
    };
    let mut adopted = 0;
    loop {
        let mut next = Vec::new();
        for (digest, (opened, _, _)) in &found.revisions {
            if opened.revision.predecessor != index.accepted_digest {
                continue;
            }
            match index.after(opened) {
                Ok((after, held)) if held & caps::CONTRIBUTE != 0 => next.push((*digest, after)),
                Ok(_) => tracing::warn!("a stored revision has a signer without a grant"),
                Err(x) => tracing::warn!("a stored revision does not verify: {x}"),
            }
        }
        // A continuation gives up a branch that is here too: that one comes
        // first, as it did, and the continuation replaces it at its end.
        if next.len() > 1 {
            next.retain(|(digest, _)| {
                let c = &found.revisions[digest].0.revision.continuation;
                c.as_ref()
                    .is_none_or(|c| !found.revisions.contains_key(&c.abandoned_digest))
            });
        }
        // The service accepted one revision per number; two would be a fork,
        // which only the owner resolves.
        if next.len() > 1 {
            return Err(format!(
                "storage holds {} different revisions {}; the owner must resolve this fork \
                 before the service can go on",
                next.len(),
                index.accepted_number + 1
            ));
        }
        let (digest, after) = match next.pop() {
            Some(n) => n,
            None => match replacement(state, &index, &found).await? {
                Some(n) => n,
                None => break,
            },
        };
        let (opened, bytes, key) = found.revisions.remove(&digest).expect("found");
        let instead = opened.revision.number <= index.accepted_number;
        adopt(state, vault, &opened, &bytes, &key, &found, instead).await?;
        index = after;
        adopted += 1;
    }
    for (opened, _, _) in found.revisions.values() {
        tracing::warn!(
            "storage holds a revision {} that does not follow the history",
            opened.revision.number
        );
    }
    adopt_extra(state, vault, &index, &found).await?;
    adopt_sidecars(state, vault, &index).await?;
    Ok(adopted)
}

/// The stored continuation that gives up the present head, by the same rules
/// as a commit.
async fn replacement(
    state: &AppState,
    index: &VaultIndex,
    found: &Found,
) -> Res<Option<(Digest, VaultIndex)>> {
    for (digest, (opened, _, _)) in &found.revisions {
        let next = index.instead(&state.db, opened).await;
        if let Ok(next) = next.map_err(|x| format!("{x:?}"))? {
            return Ok(Some((*digest, next)));
        }
    }
    Ok(None)
}

/// Reads one unknown record. What does not parse is damage or another
/// kind, which takes no part here.
async fn look(root: &dyn StorageAdapter, vault: Id, key: String, found: &mut Found) -> Res<()> {
    let read = root.read(&key, MAX_RECORD_BYTES as u64).await;
    let Some(bytes) = read.map_err(|x| format!("{key}: {x}"))? else {
        return Ok(());
    };
    let Ok(frame) = record::parse(&bytes) else {
        tracing::warn!("{key} is damaged");
        return Ok(());
    };
    match frame.record_type {
        RecordType::Revision => {
            if let Ok(r) = Revision::open(&bytes) {
                if r.revision.vault_id == vault {
                    let entry = (r, bytes.to_vec(), key);
                    found.revisions.entry(entry.0.digest).or_insert(entry);
                }
            }
        }
        RecordType::Manifest => {
            if let Ok(m) = Manifest::open(&bytes) {
                if m.manifest.vault_id == vault {
                    let stored = m
                        .manifest
                        .segments
                        .iter()
                        .map(|s| s.ciphertext_length)
                        .sum();
                    found.manifests.entry(m.digest).or_insert((m, stored, key));
                }
            }
        }
        RecordType::Snapshot | RecordType::Checkpoint | RecordType::Envelope => {
            let digest = Digest::of(&bytes);
            found.extra.entry(digest).or_insert((bytes.to_vec(), key));
        }
        _ => {}
    }
    Ok(())
}

/// Records a revision as accepted, with its manifests and receipts. The
/// usual reconciliation then checks it in every root, exports it where it
/// is missing and makes it visible.
async fn adopt(
    state: &AppState,
    vault: Id,
    opened: &OpenedRevision,
    bytes: &[u8],
    key: &str,
    found: &Found,
    instead: bool,
) -> Res<()> {
    let rev = &opened.revision;
    let mut tx = state.db.begin().await.map_err(e)?;
    if instead {
        give_up(&mut tx, vault, rev.number).await.map_err(e)?;
    }
    for d in &rev.manifest_digests {
        let stored: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM manifests WHERE vault_id = $1 AND digest = $2",
        )
        .bind(vault.0.as_slice())
        .bind(d.0.as_slice())
        .fetch_one(&mut *tx)
        .await
        .map_err(e)?;
        if stored > 0 {
            continue;
        }
        let (m, size, mkey) = found.manifests.get(d).ok_or_else(|| {
            format!(
                "revision {} names manifest {}, which no recovery root holds",
                rev.number,
                d.short()
            )
        })?;
        adopt_manifest(state, &mut tx, vault, m, *size, mkey).await?;
    }
    let operation = rev
        .operation_ids
        .first()
        .copied()
        .unwrap_or(rev.revision_id);
    sqlx::query(
        "INSERT INTO revisions (vault_id, number, digest, bytes, operation_id, reservation_id, \
         record_key, signer_device, state) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'accepted')",
    )
    .bind(vault.0.as_slice())
    .bind(rev.number as i64)
    .bind(opened.digest.0.as_slice())
    .bind(bytes)
    .bind(operation.0.as_slice())
    .bind(rev.reservation_id.0.as_slice())
    .bind(key)
    .bind(rev.signer_device.0.as_slice())
    .execute(&mut *tx)
    .await
    .map_err(e)?;
    sqlx::query("INSERT INTO export_jobs (vault_id, number) VALUES ($1, $2)")
        .bind(vault.0.as_slice())
        .bind(rev.number as i64)
        .execute(&mut *tx)
        .await
        .map_err(e)?;
    tx.commit().await.map_err(e)
}

async fn adopt_manifest(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    vault: Id,
    m: &OpenedManifest,
    size: u64,
    key: &str,
) -> Res<()> {
    let segments = &m.manifest.segments;
    let objects: Vec<Vec<u8>> = segments.iter().map(|s| s.object_id.0.to_vec()).collect();
    // The upload may have begun before the backup. Its session then has to
    // own the manifest, or the staging cleanup would take its objects for
    // an upload that nobody finished.
    let begun: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT a.session_id FROM segment_attempts a JOIN upload_sessions s USING (session_id) \
         WHERE s.vault_id = $1 AND a.object_id = ANY($2) LIMIT 1",
    )
    .bind(vault.0.as_slice())
    .bind(&objects)
    .fetch_optional(&mut **tx)
    .await
    .map_err(e)?;
    let session = match begun {
        Some(s) => {
            sqlx::query("UPDATE upload_sessions SET state = 'committed' WHERE session_id = $1")
                .bind(&s)
                .execute(&mut **tx)
                .await
                .map_err(e)?;
            // The manifest says which attempt of each segment won.
            sqlx::query("DELETE FROM receipts WHERE session_id = $1")
                .bind(&s)
                .execute(&mut **tx)
                .await
                .map_err(e)?;
            s
        }
        None => {
            let s = Id::random();
            let bounds: Vec<i64> = segments
                .iter()
                .map(|g| g.ciphertext_length as i64)
                .collect();
            sqlx::query(
                "INSERT INTO upload_sessions (session_id, vault_id, operation_id, device_id, \
                 bounds, target_id, state) VALUES ($1, $2, $3, $4, $5, $6, 'committed')",
            )
            .bind(s.0.as_slice())
            .bind(vault.0.as_slice())
            .bind(Id::random().0.as_slice())
            .bind(m.manifest.signer_device.0.as_slice())
            .bind(&bounds)
            .bind(state.primary().target_id())
            .execute(&mut **tx)
            .await
            .map_err(e)?;
            s.0.to_vec()
        }
    };
    for (i, g) in segments.iter().enumerate() {
        sqlx::query(
            "INSERT INTO receipts (session_id, segment_index, attempt_id, object_id, length, \
             digest, target_id) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(&session)
        .bind(i as i64)
        .bind(Id::random().0.as_slice())
        .bind(g.object_id.0.as_slice())
        .bind(g.ciphertext_length as i64)
        .bind(g.ciphertext_digest.0.as_slice())
        .bind(state.primary().target_id())
        .execute(&mut **tx)
        .await
        .map_err(e)?;
        gone(state, tx, vault, &g.object_id).await?;
    }
    let names: Vec<String> = segments.iter().map(|g| g.object_id.hex()).collect();
    sqlx::query(
        "INSERT INTO manifests (vault_id, digest, version_id, session_id, record_key, \
         stored_bytes, segments) VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(vault.0.as_slice())
    .bind(m.digest.0.as_slice())
    .bind(m.manifest.version_id.0.as_slice())
    .bind(&session)
    .bind(key)
    .bind(size as i64)
    .bind(serde_json::to_value(&names).map_err(e)?)
    .execute(&mut **tx)
    .await
    .map_err(e)?;
    Ok(())
}

/// An object that no target holds was purged after the backup, and the log
/// of that is lost with the database. Copies do not wait for it.
async fn gone(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    vault: Id,
    object: &Id,
) -> Res<()> {
    let key = layout::object_key(&vault, object);
    for t in &state.targets {
        match t.stat(&key).await {
            Ok(None) => {}
            // A target that does not answer may hold it.
            Ok(Some(_)) | Err(_) => return Ok(()),
        }
    }
    tracing::warn!("{key} is in no storage target");
    sqlx::query(
        "INSERT INTO deletion_log (plan_id, vault_id, target_id, key, result) \
         VALUES ($1, $2, $3, $4, 'absent')",
    )
    .bind([0u8; 16].as_slice())
    .bind(vault.0.as_slice())
    .bind(state.primary().target_id())
    .bind(&key)
    .execute(&mut **tx)
    .await
    .map_err(e)?;
    sqlx::query("UPDATE receipts SET deleted_at = now() WHERE object_id = $1")
        .bind(object.0.as_slice())
        .execute(&mut **tx)
        .await
        .map_err(e)?;
    Ok(())
}

async fn adopt_extra(state: &AppState, vault: Id, index: &VaultIndex, found: &Found) -> Res<()> {
    for (digest, (bytes, key)) in &found.extra {
        let (kind, of, number, revision, device, signer) = if let Ok(s) = Snapshot::open(bytes) {
            let r = s.snapshot;
            let at = (r.number, r.revision_digest);
            (
                "snapshot",
                r.vault_id,
                at.0,
                at.1,
                r.signer_device,
                s.signer_key,
            )
        } else if let Ok(c) = Checkpoint::open(bytes) {
            let r = c.checkpoint;
            (
                "checkpoint",
                r.vault_id,
                r.number,
                r.digest,
                r.signer_device,
                c.signer_key,
            )
        } else if let Ok((r, signer)) = KeyEnvelopeRecord::open(bytes) {
            if !owns_key(state, vault, &r.owner_digest)
                .await
                .map_err(|x| format!("{x:?}"))?
            {
                continue;
            }
            (
                "envelope",
                r.vault_id,
                index.accepted_number,
                index.accepted_digest,
                r.signer_device,
                signer,
            )
        } else {
            continue;
        };
        let named: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT digest FROM revisions WHERE vault_id = $1 AND number = $2")
                .bind(vault.0.as_slice())
                .bind(number as i64)
                .fetch_optional(&state.db)
                .await
                .map_err(e)?;
        let owner = index
            .device_keys(device, caps::MANAGE, crate::now())
            .contains(&signer);
        if of != vault || !owner || named.as_deref() != Some(revision.0.as_slice()) {
            continue;
        }
        sqlx::query(
            "INSERT INTO extra_records (vault_id, digest, kind, number, record_key, bytes, signer_device) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING",
        )
        .bind(vault.0.as_slice())
        .bind(digest.0.as_slice())
        .bind(kind)
        .bind(number as i64)
        .bind(key)
        .bind(bytes)
        .bind(device.0.as_slice())
        .execute(&state.db)
        .await
        .map_err(e)?;
    }
    Ok(())
}

/// Previews of devices that still hold their grant.
async fn adopt_sidecars(state: &AppState, vault: Id, index: &VaultIndex) -> Res<()> {
    let known: BTreeSet<String> =
        sqlx::query_scalar("SELECT record_key FROM sidecars WHERE vault_id = $1")
            .bind(vault.0.as_slice())
            .fetch_all(&state.db)
            .await
            .map_err(e)?
            .into_iter()
            .collect();
    let primary = state.primary();
    let prefix = format!("{}{}/", layout::DERIVATIVES_PREFIX, vault.hex());
    for key in list(primary.as_ref(), &prefix).await? {
        if known.contains(&key) {
            continue;
        }
        let read = primary.read(&key, MAX_RECORD_BYTES as u64).await;
        let Some(bytes) = read.map_err(|x| format!("{key}: {x}"))? else {
            continue;
        };
        let Ok(s) = Sidecar::open(&bytes) else {
            continue;
        };
        let may = index
            .device_keys(
                s.sidecar.signer_device,
                caps::DERIVE | caps::READ,
                crate::now(),
            )
            .contains(&s.signer_key);
        if s.sidecar.vault_id != vault || !may {
            continue;
        }
        sqlx::query(
            "INSERT INTO sidecars (vault_id, digest, source_version, record_key, signer_device, signer_key, role) \
             SELECT $1, $2, $3, $4, $5, $6, $8 WHERE EXISTS (SELECT 1 FROM manifests \
               WHERE vault_id = $1 AND version_id = $3 AND digest = $7) ON CONFLICT DO NOTHING",
        )
        .bind(vault.0.as_slice())
        .bind(s.digest.0.as_slice())
        .bind(s.sidecar.source_version.0.as_slice())
        .bind(&key)
        .bind(s.sidecar.signer_device.0.as_slice())
        .bind(s.signer_key.as_slice())
        .bind(s.sidecar.source_manifest.0.as_slice())
        .bind(&s.sidecar.role)
        .execute(&state.db)
        .await
        .map_err(e)?;
    }
    Ok(())
}

/// PostgreSQL starts a new timeline when it is restored to a point in time.
async fn new_timeline(state: &AppState) -> Res<bool> {
    // Without the right to read it, storage alone tells.
    let Ok(now) =
        sqlx::query_scalar::<_, String>("SELECT timeline_id::text FROM pg_control_checkpoint()")
            .fetch_one(&state.db)
            .await
    else {
        return Ok(false);
    };
    let before: Option<String> =
        sqlx::query_scalar("SELECT value FROM service_state WHERE name = 'timeline'")
            .fetch_optional(&state.db)
            .await
            .map_err(e)?;
    sqlx::query(
        "INSERT INTO service_state (name, value) VALUES ('timeline', $1) \
         ON CONFLICT (name) DO UPDATE SET value = excluded.value",
    )
    .bind(&now)
    .execute(&state.db)
    .await
    .map_err(e)?;
    Ok(before.is_some_and(|b| b != now))
}

/// What a worker or a client held when the old database ended is void: its
/// lease epochs can never come again.
async fn fence(state: &AppState) -> Res<()> {
    tracing::warn!("the database was restored; old leases and reservations are void");
    for sql in [
        "UPDATE jobs SET lease_epoch = lease_epoch + $1, lease_until = NULL, lease_holder = NULL, \
         state = CASE WHEN state = 'leased' THEN 'open' ELSE state END",
        "UPDATE export_jobs SET lease_epoch = lease_epoch + $1, lease_until = NULL",
        "UPDATE replica_progress SET lease_epoch = lease_epoch + $1, lease_until = NULL",
        "UPDATE deletion_plans SET lease_epoch = lease_epoch + $1, lease_until = NULL",
    ] {
        sqlx::query(sql)
            .bind(FENCE)
            .execute(&state.db)
            .await
            .map_err(e)?;
    }
    sqlx::query("UPDATE reservations SET state = 'released' WHERE state = 'active'")
        .execute(&state.db)
        .await
        .map_err(e)?;
    Ok(())
}
