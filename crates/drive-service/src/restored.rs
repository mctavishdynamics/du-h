//! After the operator restored PostgreSQL from a backup, the storage roots
//! can hold more history than the database. Before the service accepts any
//! write it reads their records and takes in every signed revision that
//! follows its latest one, by the same checks as a commit
//! (HistoryContinuation.serviceRestore). A service that went on from the old
//! head instead would fork the history of every vault. A vault whose history
//! forks in storage, or lacks a part there, takes no change until that is
//! resolved; the other vaults go on.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use drive_archive::encoding::MAX_RECORD_BYTES;
use drive_archive::history::{verify, BranchSelector, History};
use drive_archive::model::{
    caps, Bootstrap, Checkpoint, KeyEnvelopeRecord, Manifest, OpenedManifest, OpenedRevision,
    Revision, SegmentRef, Sidecar, Snapshot,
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
    // What a closed account left goes with the next cleanup.
    let closed: Vec<String> = sqlx::query_scalar("SELECT key FROM closure_keys WHERE key LIKE $1")
        .bind(format!("{}%", layout::BOOTSTRAP_PREFIX))
        .fetch_all(&state.db)
        .await
        .map_err(e)?;
    known.extend(closed);
    // The account of a vault is not in storage, so an operator decides.
    for key in list(state.primary().as_ref(), layout::BOOTSTRAP_PREFIX).await? {
        if !known.contains(&key) {
            tracing::warn!(
                "storage holds {key}, a vault that this database does not know; \
                 `drive-service adopt-vault` takes it in"
            );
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
    let mut hold = None;
    let mut adopted = 0;
    let mut next = follow(state, &index, &mut found).await?;
    if let Some((from, path)) = next.instead.take() {
        // The owner gave up the head of the database after the backup.
        match lacking_of(state, vault, &path, &found).await? {
            Some(why) => hold = Some(("incomplete", why)),
            None => {
                let mut tx = state.db.begin().await.map_err(e)?;
                give_up(&mut tx, vault, from).await.map_err(e)?;
                for digest in &path {
                    let (opened, bytes, key) = &found.revisions[digest];
                    adopt_manifests(state, &mut tx, vault, opened, &found).await?;
                    accept(&mut tx, vault, opened, bytes, key).await?;
                }
                tx.commit().await.map_err(e)?;
                adopted += path.len() as u64;
                index = VaultIndex::load(&state.db, vault)
                    .await
                    .map_err(|x| format!("{x:?}"))?
                    .ok_or("the vault is gone")?;
                next = follow(state, &index, &mut found).await?;
            }
        }
    }
    for digest in &next.path {
        let digest = *digest;
        let (opened, bytes, key) = &found.revisions[&digest];
        let after = match index.after(opened) {
            Ok((after, ..)) => after,
            Err(x) => {
                hold = Some((
                    "incomplete",
                    format!("revision {} is refused: {}", opened.revision.number, e(x)),
                ));
                break;
            }
        };
        if let Some(d) = lacking(state, vault, opened, &found).await? {
            hold = Some((
                "incomplete",
                format!(
                    "revision {} names manifest {}, which no recovery root holds",
                    opened.revision.number,
                    d.short()
                ),
            ));
            break;
        }
        let mut tx = state.db.begin().await.map_err(e)?;
        adopt_manifests(state, &mut tx, vault, opened, &found).await?;
        accept(&mut tx, vault, opened, bytes, key).await?;
        after.fence_removed(&mut tx).await.map_err(e)?;
        tx.commit().await.map_err(e)?;
        index = after;
        adopted += 1;
    }
    if hold.is_none() && !next.branches.is_empty() {
        hold = Some((
            "fork",
            format!(
                "the history forks after revision {} into {} branches, {}; the owner chooses one on an owner device",
                next.beside.map_or(index.accepted_number, |n| n.min(index.accepted_number)),
                next.heads.len(),
                next.heads
                    .iter()
                    .map(|d| d.short().to_string())
                    .collect::<Vec<_>>()
                    .join(" and ")
            ),
        ));
    }
    keep_given_up(state, vault, &next.given_up, &found).await?;
    keep_hold(state, vault, &found, hold, &next.branches, next.unresolved).await?;
    adopt_extra(state, vault, &index, &found).await?;
    adopt_sidecars(state, vault, &index).await?;
    Ok(adopted)
}

/// What follows the head of the database in storage.
#[derive(Default)]
struct Next {
    /// The revisions that every remaining branch shares, in order.
    path: Vec<Digest>,
    /// The revisions of the branches after them, when several remain, and of
    /// those that leave the accepted history before its head.
    branches: BTreeSet<Digest>,
    /// The last revision of each branch between which the owner chooses.
    heads: Vec<Digest>,
    /// The last accepted revision before the first branch that does not go
    /// through the head of the database.
    beside: Option<u64>,
    /// Whether any fork of this vault still waits for the owner.
    unresolved: bool,
    /// When the owner gave up the head of the database: the number from which
    /// other revisions take the place of the accepted ones, and those.
    instead: Option<(u64, Vec<Digest>)>,
    /// Revisions of storage that a continuation gave up, with its number.
    given_up: Vec<(u64, Digest)>,
}

/// Verifies all that is known with the rules of every reader: a branch that
/// a continuation abandoned does not count.
async fn follow(state: &AppState, index: &VaultIndex, found: &mut Found) -> Res<Next> {
    if found.revisions.is_empty() {
        return Ok(Next::default());
    }
    let mut all = HashMap::new();
    let kept: Vec<(Vec<u8>, bool)> = sqlx::query_as(
        "SELECT bytes, true FROM revisions WHERE vault_id = $1 \
         UNION ALL SELECT bytes, false FROM abandoned_revisions WHERE vault_id = $1",
    )
    .bind(index.vault.0.as_slice())
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    let mut accepted = BTreeSet::new();
    for (bytes, is_accepted) in kept {
        let opened = Revision::open(&bytes).map_err(|x| x.message)?;
        if is_accepted {
            accepted.insert(opened.digest);
        }
        all.insert(opened.digest, opened.into());
    }
    for (digest, (opened, _, _)) in &found.revisions {
        all.insert(*digest, opened.clone().into());
    }
    let history = loop {
        let h = verify(
            &index.bootstrap,
            index.bootstrap_digest,
            &all,
            &BranchSelector::None,
        );
        // The service takes a revision only from a contributor.
        let refused: Vec<Digest> = h
            .nodes
            .iter()
            .filter(|n| n.number > 0 && n.signer_caps & caps::CONTRIBUTE == 0)
            .map(|n| n.digest)
            .filter(|d| found.revisions.contains_key(d))
            .collect();
        if refused.is_empty() {
            break h;
        }
        for d in refused {
            tracing::warn!("a stored revision has a signer without a grant");
            all.remove(&d);
            found.revisions.remove(&d);
        }
    };
    for r in &history.rejected {
        tracing::warn!("a stored revision does not verify: {}", r.reason);
    }
    let ends: Vec<Vec<Digest>> = history
        .branches
        .iter()
        .filter(|b| !b.abandoned)
        .filter_map(|b| after_head(&history, b.head_digest, index.accepted_digest))
        .filter(|p| !p.is_empty())
        .collect();
    let mut next = Next {
        unresolved: history.unresolved_fork,
        heads: ends.iter().filter_map(|p| p.last().copied()).collect(),
        ..Default::default()
    };
    if let Some(first) = ends.first() {
        let shared = (0..first.len())
            .take_while(|&i| ends.iter().all(|p| p.get(i) == first.get(i)))
            .count();
        next.path = first[..shared].to_vec();
        for p in &ends {
            next.branches.extend(&p[shared..]);
        }
    }
    let live = || history.branches.iter().filter(|b| !b.abandoned);
    if live().count() > 1 {
        for b in live() {
            if after_head(&history, b.head_digest, index.accepted_digest).is_some() {
                continue;
            }
            let path = after_head(&history, b.head_digest, index.bootstrap_digest)
                .ok_or("a branch does not begin at the bootstrap")?;
            let shared = path.iter().take_while(|d| accepted.contains(d)).count();
            next.branches.extend(&path[shared..]);
            let before = next.beside.map_or(shared as u64, |n| n.min(shared as u64));
            next.beside = Some(before);
        }
        if next.beside.is_some() {
            next.heads = live().map(|b| b.head_digest).collect();
        }
    }
    next.given_up = given_up(&history, &all, found);
    let mut left = history.branches.iter().filter(|b| !b.abandoned);
    if let (Some(only), None) = (left.next(), left.next()) {
        let mut path = after_head(&history, only.head_digest, index.bootstrap_digest)
            .ok_or("a branch does not begin at the bootstrap")?;
        let head = index.accepted_digest;
        let gave_up = history.branches.iter().any(|b| {
            b.abandoned
                && (b.head_digest == head || after_head(&history, b.head_digest, head).is_some())
        });
        if !path.contains(&head) && gave_up {
            let shared = path.iter().take_while(|d| accepted.contains(d)).count();
            next.instead = Some((shared as u64 + 1, path.split_off(shared)));
        }
    }
    // An old branch stays in storage for ever; only news are worth a line.
    let taken: BTreeSet<Digest> = history.nodes.iter().map(|n| n.digest).collect();
    for (digest, (opened, _, _)) in &found.revisions {
        if !taken.contains(digest) && !all.contains_key(&opened.revision.predecessor) {
            tracing::warn!(
                "storage holds a revision {} that does not follow the history",
                opened.revision.number
            );
        }
    }
    Ok(next)
}

/// The revisions of storage on abandoned branches, up to where a remaining
/// branch leaves them.
fn given_up(
    history: &History,
    all: &drive_archive::history::Revisions,
    found: &Found,
) -> Vec<(u64, Digest)> {
    let mut used = BTreeSet::new();
    for b in history.branches.iter().filter(|b| !b.abandoned) {
        let mut at = history.nodes.iter().position(|n| n.digest == b.head_digest);
        while let Some(i) = at {
            used.insert(i);
            at = history.nodes[i].parent;
        }
    }
    let mut out = Vec::new();
    for &i in &used {
        let digest = history.nodes[i].digest;
        let continuation = all
            .get(&digest)
            .and_then(|r| r.revision.continuation.as_ref());
        let Some(c) = continuation.filter(|_| !history.uncounted.contains(&digest)) else {
            continue;
        };
        let mut at = history
            .nodes
            .iter()
            .position(|n| n.digest == c.abandoned_digest);
        while let Some(n) = at.filter(|n| !used.contains(n)) {
            if found.revisions.contains_key(&history.nodes[n].digest) {
                out.push((history.nodes[i].number, history.nodes[n].digest));
            }
            at = history.nodes[n].parent;
        }
    }
    out
}

/// Whether the continuation in `new` abandons its branch by the rules of
/// every reader (format section 7, rule 4).
pub(crate) async fn counts(state: &AppState, vault: Id, new: &OpenedRevision) -> Res<bool> {
    let index = VaultIndex::load(&state.db, vault)
        .await
        .map_err(|x| format!("{x:?}"))?
        .ok_or("the vault is gone")?;
    let known: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT bytes FROM revisions WHERE vault_id = $1 \
         UNION ALL SELECT bytes FROM fork_revisions WHERE vault_id = $1",
    )
    .bind(vault.0.as_slice())
    .fetch_all(&state.db)
    .await
    .map_err(e)?;
    let mut all = HashMap::from([(new.digest, new.clone().into())]);
    for bytes in known {
        let opened = Revision::open(&bytes).map_err(|x| x.message)?;
        all.insert(opened.digest, opened.into());
    }
    let h = verify(
        &index.bootstrap,
        index.bootstrap_digest,
        &all,
        &BranchSelector::None,
    );
    Ok(h.nodes.iter().any(|n| n.digest == new.digest) && !h.uncounted.contains(&new.digest))
}

/// Keeps a revision that the continuation at `by` gave up, for the devices
/// that ask for it.
pub(crate) async fn keep_abandoned(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    vault: Id,
    by: u64,
    opened: &OpenedRevision,
    bytes: &[u8],
    key: &str,
) -> Res<()> {
    sqlx::query(
        "INSERT INTO abandoned_revisions (vault_id, digest, number, by_number, bytes, record_key, \
         signer_device) VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING",
    )
    .bind(vault.0.as_slice())
    .bind(opened.digest.0.as_slice())
    .bind(opened.revision.number as i64)
    .bind(by as i64)
    .bind(bytes)
    .bind(key)
    .bind(opened.revision.signer_device.0.as_slice())
    .execute(&mut **tx)
    .await
    .map_err(e)?;
    Ok(())
}

async fn keep_given_up(
    state: &AppState,
    vault: Id,
    given_up: &[(u64, Digest)],
    found: &Found,
) -> Res<()> {
    let mut tx = state.db.begin().await.map_err(e)?;
    for (by, digest) in given_up {
        let (opened, bytes, key) = &found.revisions[digest];
        if lacking(state, vault, opened, found).await?.is_none() {
            adopt_manifests(state, &mut tx, vault, opened, found).await?;
        }
        keep_abandoned(&mut tx, vault, *by, opened, bytes, key).await?;
    }
    tx.commit().await.map_err(e)
}

/// What is missing for a path of revisions, in words.
async fn lacking_of(
    state: &AppState,
    vault: Id,
    path: &[Digest],
    found: &Found,
) -> Res<Option<String>> {
    for digest in path {
        let Some((opened, ..)) = found.revisions.get(digest) else {
            return Ok(Some(format!(
                "revision {} is not in storage",
                digest.short()
            )));
        };
        if let Some(d) = lacking(state, vault, opened, found).await? {
            return Ok(Some(format!(
                "revision {} names manifest {}, which no recovery root holds",
                opened.revision.number,
                d.short()
            )));
        }
    }
    Ok(None)
}

/// The revisions after `from` up to the head `to`, or none when that branch
/// does not go through `from`.
fn after_head(history: &History, to: Digest, from: Digest) -> Option<Vec<Digest>> {
    let mut at = history.nodes.iter().position(|n| n.digest == to)?;
    let mut out = Vec::new();
    while history.nodes[at].digest != from {
        out.push(history.nodes[at].digest);
        at = history.nodes[at].parent?;
    }
    out.reverse();
    Some(out)
}

/// A manifest of the revision that neither the database nor storage has.
async fn lacking(
    state: &AppState,
    vault: Id,
    opened: &OpenedRevision,
    found: &Found,
) -> Res<Option<Digest>> {
    let mut unknown = opened.revision.manifest_digests.clone();
    unknown.retain(|d| !found.manifests.contains_key(d));
    let kept: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT digest FROM manifests WHERE vault_id = $1 AND digest = ANY($2)")
            .bind(vault.0.as_slice())
            .bind(crate::export::digest_list(&unknown))
            .fetch_all(&state.db)
            .await
            .map_err(e)?;
    Ok(unknown
        .into_iter()
        .find(|d| !kept.iter().any(|k| k.as_slice() == d.0.as_slice())))
}

/// Notes why a vault takes no change, with the branches of its fork, or that
/// it is in order.
async fn keep_hold(
    state: &AppState,
    vault: Id,
    found: &Found,
    hold: Option<(&str, String)>,
    branches: &BTreeSet<Digest>,
    unresolved: bool,
) -> Res<()> {
    let mut tx = state.db.begin().await.map_err(e)?;
    let Some((kind, reason)) = hold else {
        // Of more than two branches, some can still wait after the first
        // choice of the owner. They no longer follow the head.
        if !unresolved {
            for sql in [
                "DELETE FROM fork_revisions WHERE vault_id = $1",
                "DELETE FROM vault_holds WHERE vault_id = $1",
            ] {
                sqlx::query(sql)
                    .bind(vault.0.as_slice())
                    .execute(&mut *tx)
                    .await
                    .map_err(e)?;
            }
        }
        return tx.commit().await.map_err(e);
    };
    tracing::error!("vault {vault} takes no change: {reason}");
    sqlx::query("DELETE FROM fork_revisions WHERE vault_id = $1")
        .bind(vault.0.as_slice())
        .execute(&mut *tx)
        .await
        .map_err(e)?;
    for digest in branches {
        let Some((opened, bytes, key)) = found.revisions.get(digest) else {
            // It was given up, and something else goes on from it.
            again_forked(&mut tx, vault, digest).await?;
            continue;
        };
        if lacking(state, vault, opened, found).await?.is_none() {
            adopt_manifests(state, &mut tx, vault, opened, found).await?;
        }
        sqlx::query(
            "INSERT INTO fork_revisions (vault_id, digest, number, predecessor, record_key, bytes) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(vault.0.as_slice())
        .bind(digest.0.as_slice())
        .bind(opened.revision.number as i64)
        .bind(opened.revision.predecessor.0.as_slice())
        .bind(key)
        .bind(bytes)
        .execute(&mut *tx)
        .await
        .map_err(e)?;
    }
    sqlx::query(
        "INSERT INTO vault_holds (vault_id, kind, reason) VALUES ($1, $2, $3) \
         ON CONFLICT (vault_id) DO UPDATE SET kind = excluded.kind, reason = excluded.reason",
    )
    .bind(vault.0.as_slice())
    .bind(kind)
    .bind(reason)
    .execute(&mut *tx)
    .await
    .map_err(e)?;
    tx.commit().await.map_err(e)
}

/// Puts an abandoned revision back among the branches between which the owner
/// chooses.
pub(crate) async fn again_forked(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    vault: Id,
    digest: &Digest,
) -> Res<()> {
    let (number, key, bytes): (i64, String, Vec<u8>) = sqlx::query_as(
        "SELECT number, record_key, bytes FROM abandoned_revisions \
         WHERE vault_id = $1 AND digest = $2",
    )
    .bind(vault.0.as_slice())
    .bind(digest.0.as_slice())
    .fetch_one(&mut **tx)
    .await
    .map_err(e)?;
    let opened = Revision::open(&bytes).map_err(|x| x.message)?;
    sqlx::query(
        "INSERT INTO fork_revisions (vault_id, digest, number, predecessor, record_key, bytes) \
         VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT DO NOTHING",
    )
    .bind(vault.0.as_slice())
    .bind(digest.0.as_slice())
    .bind(number)
    .bind(opened.revision.predecessor.0.as_slice())
    .bind(key)
    .bind(bytes)
    .execute(&mut **tx)
    .await
    .map_err(e)?;
    Ok(())
}

/// Takes in a vault that only storage knows, for an account that the operator
/// names. The service must be stopped.
pub async fn adopt_vault(state: &AppState, vault: Id, account: &str, shared: bool) -> Res<u64> {
    let known: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM vaults WHERE vault_id = $1)")
            .bind(vault.0.as_slice())
            .fetch_one(&state.db)
            .await
            .map_err(e)?;
    if known {
        return Err(format!("the database knows the vault {vault} already"));
    }
    let key = layout::bootstrap_key(&vault);
    let mut bytes = None;
    for root in &state.roots {
        let read = root.read(&key, MAX_RECORD_BYTES as u64).await;
        bytes = read.map_err(|x| format!("target {}: {x}", root.target_id()))?;
        if bytes.is_some() {
            break;
        }
    }
    let bytes = bytes.ok_or_else(|| format!("no recovery root holds a vault {vault}"))?;
    let (bootstrap, digest) = Bootstrap::open(&bytes).map_err(|x| x.message)?;
    if bootstrap.vault_id != vault {
        return Err(format!("the record {key} is of another vault"));
    }
    let mut found = Found::default();
    for root in &state.roots {
        for key in list(root.as_ref(), &layout::records_prefix(&vault)).await? {
            look(root.as_ref(), vault, key, &mut found).await?;
        }
    }
    // Everything is looked at before the database changes.
    let index = VaultIndex::new(account.into(), bootstrap, digest);
    let next = follow(state, &index, &mut found).await?;
    if !next.branches.is_empty() {
        return Err(format!(
            "the history of the vault {vault} forks after revision {}; the owner must resolve the fork first",
            next.path.len()
        ));
    }
    if next.path.is_empty() {
        return Err(format!(
            "storage holds no whole revision of the vault {vault}"
        ));
    }
    for d in &next.path {
        let opened = &found.revisions[d].0;
        if let Some(m) = lacking(state, vault, opened, &found).await? {
            return Err(format!(
                "revision {} names manifest {}, which no recovery root holds",
                opened.revision.number,
                m.short()
            ));
        }
    }
    sqlx::query(
        "INSERT INTO vaults (vault_id, account, create_operation, bootstrap, bootstrap_digest, shared) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(vault.0.as_slice())
    .bind(account)
    .bind(Id::random().0.as_slice())
    .bind(&bytes[..])
    .bind(digest.0.as_slice())
    .bind(shared)
    .execute(&state.db)
    .await
    .map_err(e)?;
    // From here on a repeat is the usual start: it takes in what is left.
    let adopted = one_vault(state, vault).await?;
    crate::export::reconcile(state).await?;
    Ok(adopted)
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

/// Records the manifests of a revision, with their receipts.
async fn adopt_manifests(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    vault: Id,
    opened: &OpenedRevision,
    found: &Found,
) -> Res<()> {
    for d in &opened.revision.manifest_digests {
        let stored: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM manifests WHERE vault_id = $1 AND digest = $2",
        )
        .bind(vault.0.as_slice())
        .bind(d.0.as_slice())
        .fetch_one(&mut **tx)
        .await
        .map_err(e)?;
        if stored > 0 {
            continue;
        }
        let (m, size, key) = found
            .manifests
            .get(d)
            .ok_or_else(|| format!("manifest {} is not in storage", d.short()))?;
        adopt_manifest(state, tx, vault, m, *size, key).await?;
    }
    Ok(())
}

/// Records a stored revision as accepted. The usual reconciliation then
/// checks it in every root, exports it where it is missing and makes it
/// visible.
pub(crate) async fn accept(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    vault: Id,
    opened: &OpenedRevision,
    bytes: &[u8],
    key: &str,
) -> Res<()> {
    let rev = &opened.revision;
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
    .execute(&mut **tx)
    .await
    .map_err(e)?;
    sqlx::query("INSERT INTO export_jobs (vault_id, number) VALUES ($1, $2)")
        .bind(vault.0.as_slice())
        .bind(rev.number as i64)
        .execute(&mut **tx)
        .await
        .map_err(e)?;
    Ok(())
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
        locate(state, tx, vault, g).await?;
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

/// Notes where an object is that only storage knew. One that no target holds
/// was purged after the backup, and the log of that is lost with the
/// database. Copies do not wait for it.
async fn locate(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    vault: Id,
    segment: &SegmentRef,
) -> Res<()> {
    let object = &segment.object_id;
    let key = layout::object_key(&vault, object);
    let mut away = false;
    for t in &state.targets {
        match t.stat(&key).await {
            Ok(None) => {}
            // The filler and the check find the other copies and read them.
            Ok(Some(_)) => {
                sqlx::query("UPDATE receipts SET target_id = $2 WHERE object_id = $1")
                    .bind(object.0.as_slice())
                    .bind(t.target_id())
                    .execute(&mut **tx)
                    .await
                    .map_err(e)?;
                return Ok(());
            }
            // A target that does not answer may hold it.
            Err(_) => away = true,
        }
    }
    if away {
        return Ok(());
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
        let owner = if kind == "envelope" {
            // What it wraps is still needed after the owner device that
            // signed it was replaced.
            index.authority.grants.values().any(|g| {
                g.grant.device_id == device
                    && g.grant.device_signing_key == signer
                    && g.grant.capabilities & caps::MANAGE != 0
            })
        } else {
            index
                .device_keys(device, caps::MANAGE, crate::now())
                .contains(&signer)
        };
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
            "INSERT INTO sidecars (vault_id, digest, source_version, record_key, signer_device, signer_key, role, length) \
             SELECT $1, $2, $3, $4, $5, $6, $8, $9 WHERE EXISTS (SELECT 1 FROM manifests \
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
        .bind(bytes.len() as i64)
        .execute(&state.db)
        .await
        .map_err(e)?;
    }
    Ok(())
}

/// Whether this is the first start after the database was restored.
pub(crate) async fn just_restored(state: &AppState) -> Res<bool> {
    let timelines = timelines(state).await?;
    Ok(timelines.is_some_and(|(before, now)| before.is_some_and(|b| b != now)))
}

/// The timeline of the last start and the present one. Without the right to
/// read it, storage alone tells of a restore.
async fn timelines(state: &AppState) -> Res<Option<(Option<String>, String)>> {
    let Ok(now) =
        sqlx::query_scalar::<_, String>("SELECT timeline_id::text FROM pg_control_checkpoint()")
            .fetch_one(&state.db)
            .await
    else {
        return Ok(None);
    };
    let before = sqlx::query_scalar("SELECT value FROM service_state WHERE name = 'timeline'")
        .fetch_optional(&state.db)
        .await
        .map_err(e)?;
    Ok(Some((before, now)))
}

/// PostgreSQL starts a new timeline when it is restored to a point in time.
async fn new_timeline(state: &AppState) -> Res<bool> {
    let Some((before, now)) = timelines(state).await? else {
        return Ok(false);
    };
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
        // Somebody may have taken the closure back after the backup.
        "UPDATE accounts SET close_after = greatest(close_after, now() + (close_after - closing_since) \
           + make_interval(secs => 0 * $1)), closing_since = now() WHERE closing_since IS NOT NULL",
    ] {
        sqlx::query(sql)
            .bind(FENCE)
            .execute(&state.db)
            .await
            .map_err(e)?;
    }
    // The check that follows tells what was deleted after the backup from a
    // loss as well as it can.
    sqlx::query(
        "INSERT INTO service_state (name, value) VALUES ('restored', now()::text) \
         ON CONFLICT (name) DO UPDATE SET value = excluded.value",
    )
    .execute(&state.db)
    .await
    .map_err(e)?;
    sqlx::query("UPDATE reservations SET state = 'released' WHERE state = 'active'")
        .execute(&state.db)
        .await
        .map_err(e)?;
    Ok(())
}
