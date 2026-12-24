//! Maintenance on an owner device: purges, trash expiry and deletion
//! plans. The device computes from its verified catalog the objects that
//! only purged versions use, signs a plan for every locator of them, and
//! the service runs it as a dry run first.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use drive_archive::catalog::NodeKind;
use drive_archive::model::{caps, OpKind, Operation, SegmentRef};
use drive_archive::{layout, Id};
use drive_client::Session;
use drive_protocol::plan::{DeletionPlan, Locator};
use drive_remote::RemoteStore;
use serde_json::{json, Value};

use crate::daemon::Daemon;

/// The trash period of the retention defaults.
pub const TRASH_DAYS: u64 = 30;
/// How often an owner device cleans up by itself.
const CLEANUP_EVERY: u64 = 86400;
/// The next try after a cleanup that did not come to its end.
const CLEANUP_RETRY: u64 = 3600;
/// The most locators of one plan; the service refuses more than 100,000.
const PLAN_LOCATORS: usize = 50_000;

/// The trash period and the time between two cleanups, in seconds.
fn periods() -> (u64, u64) {
    let given = crate::hook!("DRIVE_TEST_PERIODS").and_then(|v| {
        let (trash, every) = v.split_once(',')?;
        Some((trash.parse().ok()?, every.parse().ok()?))
    });
    given.unwrap_or((TRASH_DAYS * 86400, CLEANUP_EVERY))
}

/// The objects that only purged versions use, with their references.
pub fn unreferenced(s: &Session) -> BTreeMap<Id, SegmentRef> {
    let mut live = BTreeSet::new();
    let mut dead = BTreeMap::new();
    for node in s.catalog.nodes.values() {
        for v in &node.versions {
            let Some(m) = s.archive.manifests.get(&v.manifest_digest) else {
                continue;
            };
            for seg in &m.manifest.segments {
                if v.purged {
                    dead.insert(seg.object_id, seg.clone());
                } else {
                    live.insert(seg.object_id);
                }
            }
        }
    }
    dead.retain(|k, _| !live.contains(k));
    dead
}

/// The nodes that have been in trash longer than the trash period, with the
/// time at which each went there. `heads` are revisions that this device
/// saw, each with its time: what is newer than one of them is not older
/// than its time, whatever clock the device had that signed it.
fn expired_trash(s: &Session, now: u64, heads: &[(u64, u64)]) -> Vec<(Id, u64)> {
    let created: BTreeMap<u64, u64> = s
        .history
        .chain
        .iter()
        .map(|&i| &s.history.nodes[i])
        .filter_map(|n| {
            s.archive
                .revisions
                .get(&n.digest)
                .map(|r| (n.number, r.revision.created_at))
        })
        .collect();
    s.catalog
        .nodes
        .values()
        .filter(|n| !n.purged)
        .filter_map(|n| n.trashed.as_ref().map(|t| (n.id, t.revision)))
        .filter_map(|(id, r)| {
            let before = heads.iter().filter(|(n, _)| *n < r).map(|(_, at)| *at);
            let since = before.chain([*created.get(&r)?]).max()?;
            (now.saturating_sub(since) > periods().0).then_some((id, since))
        })
        .collect()
}

/// The bytes of every retained version at and below a node.
fn bytes_below(s: &Session, id: Id) -> u64 {
    let mut open = vec![id];
    let mut sum = 0;
    while let Some(id) = open.pop() {
        open.extend(s.catalog.children(id).iter().map(|n| n.id));
        for v in s.catalog.nodes[&id].versions.iter().filter(|v| !v.purged) {
            sum += s.version_facts(v).map_or(0, |(_, _, size)| size);
        }
    }
    sum
}

/// The objects that only purged versions use and that are still stored.
fn removable(s: &Session, remote: &RemoteStore) -> Result<BTreeMap<Id, SegmentRef>, String> {
    let mut dead = unreferenced(s);
    let all: Vec<Id> = dead.keys().copied().collect();
    let stored = remote
        .stored_objects(s.state.vault(), &all)
        .map_err(|e| e.message)?;
    // A service that cannot tell sorts them out itself in the dry run.
    if let Some(stored) = stored {
        dead.retain(|id, _| stored.contains(id));
    }
    Ok(dead)
}

impl Daemon {
    /// Purges an item of the trash with its history, or one version
    /// committed at a revision. An item that is not in the trash is purged
    /// only when `live` asks for it. It needs manage and is one signed
    /// revision.
    pub fn purge(&self, path: &str, version: Option<u64>, live: bool) -> Result<Value, String> {
        self.owner_session(|s, _| {
            let found = if live {
                s.resolve(path)
            } else if version.is_some() {
                s.resolve_trashed(path).or_else(|_| s.resolve(path))
            } else {
                s.resolve_trashed(path).map_err(|e| {
                    if s.resolve(path).is_ok() {
                        e.context("it is not deleted; to purge the item that is in use, add --live")
                    } else {
                        e
                    }
                })
            };
            let id = found.map_err(|e| e.message)?;
            let node = &s.catalog.nodes[&id];
            let kind = if node.kind == NodeKind::Folder {
                "folder"
            } else {
                "file"
            };
            let place = if s.catalog.in_trash(id) {
                "trash"
            } else {
                "live"
            };
            let mut op = Operation::new(OpKind::Purge, id);
            if let Some(rev) = version {
                let v = s.catalog.nodes[&id]
                    .versions
                    .iter()
                    .find(|v| v.revision == rev && !v.purged)
                    .ok_or_else(|| format!("{path} has no retained version from revision {rev}"))?;
                op.version_id = Some(v.version_id);
            }
            s.commit(vec![op], &[]).map_err(|e| e.message)?;
            Ok(json!({ "revision": s.head().0, "path": path, "kind": kind, "was": place }))
        })
    }

    /// What [`Self::gc_plan`] would do now, and changes nothing: what it
    /// would purge from the trash, and what is ready to be deleted.
    pub fn gc_preview(&self, expire_trash: bool) -> Result<Value, String> {
        self.reading(|s, remote| {
            let expiring = if expire_trash {
                expired_trash(s, (s.clock)(), &[])
            } else {
                Vec::new()
            };
            let list: Vec<Value> = expiring
                .iter()
                .map(|(id, at)| {
                    let n = &s.catalog.nodes[id];
                    let from = n.trashed.as_ref().map(|t| t.original_parent);
                    let folder = from.map(|f| s.catalog.display_path(f)).unwrap_or_default();
                    json!({
                        "id": id.hex(), "at": at, "bytes": bytes_below(s, *id),
                        "path": format!("{}/{}", folder.trim_end_matches('/'), n.name_text()),
                        "kind": if n.kind == NodeKind::Folder { "folder" } else { "file" },
                    })
                })
                .collect();
            let dead = removable(s, remote)?;
            Ok(json!({
                "preview": true, "expiring": list, "objects": dead.len(),
                "bytes": dead.values().map(|d| d.ciphertext_length).sum::<u64>(),
            }))
        })
    }

    /// Computes, signs and submits a deletion plan for every object that
    /// only purged versions use; with `expire_trash`, first purges what has
    /// been in trash longer than the trash period. The answer is the dry run.
    pub fn gc_plan(&self, expire_trash: bool) -> Result<Value, String> {
        self.clean(expire_trash, &[])
    }

    /// Cleans up once a day, beside the scheduler, which calls it when idle.
    pub(crate) fn cleanup_due(self: &Arc<Self>) {
        let due = *self.cleanup_at.lock().expect("cleanup");
        if drive_client::system_clock() < due || self.last().is_err() {
            return;
        }
        self.beside("cleanup", |me| {
            let now = drive_client::system_clock();
            let last = me.note("cleanup")["at"].as_u64().unwrap_or(0);
            let every = periods().1;
            // A clock that was set back does not stop the cleanup for long.
            let next = if last <= now && now < last + every {
                last + every
            } else {
                match me.clean_by_itself(now) {
                    Ok(None) => now + every,
                    Ok(Some(mut done)) => {
                        done["at"] = json!(now);
                        let _ = me.set_note("cleanup", &done);
                        now + every
                    }
                    Err(e) => {
                        eprintln!("the daily cleanup did not run: {e}");
                        now + CLEANUP_RETRY.min(every)
                    }
                }
            };
            *me.cleanup_at.lock().expect("cleanup") = next;
        });
    }

    /// One daily cleanup: nothing on a device that is no owner device, and
    /// nothing while a plan waits, runs or halts the deletion.
    fn clean_by_itself(&self, now: u64) -> Result<Option<Value>, String> {
        let seen = self.reading(|s, remote| {
            if s.keys.owner.is_none() || !drive_client::view::has_caps(s, caps::MANAGE) {
                return Ok(None);
            }
            let p = remote.plans(s.state.vault()).map_err(|e| e.message)?;
            let open = p
                .plans
                .iter()
                .any(|p| matches!(p.state.as_str(), "pending" | "executing" | "stale"));
            let heads = self.note("heads");
            let mut heads: Vec<(u64, u64)> = serde_json::from_value(heads).unwrap_or_default();
            let work =
                !expired_trash(s, now, &heads).is_empty() || !removable(s, remote)?.is_empty();
            heads.push((s.head().0, now));
            // The newest one from before the trash period is enough.
            let old = heads.partition_point(|(_, at)| now.saturating_sub(*at) > periods().0);
            heads.drain(..old.saturating_sub(1));
            self.set_note("heads", &json!(heads))?;
            Ok(Some((
                p.halted.or(open.then(|| "a plan is open".into())),
                work,
                heads,
            )))
        })?;
        Ok(match seen {
            None => None,
            Some((Some(why), true, _)) => Some(json!({ "waits": why })),
            Some((None, true, heads)) => {
                let r = self.clean(true, &heads)?;
                Some(json!({ "expiredFromTrash": r["expiredFromTrash"],
                             "plan": r["plan"]["planId"] }))
            }
            Some((_, false, _)) => Some(json!({ "expiredFromTrash": 0, "plan": null })),
        })
    }

    fn clean(&self, expire_trash: bool, heads: &[(u64, u64)]) -> Result<Value, String> {
        self.owner_session(|s, remote| {
            let vault = s.state.vault();
            let mut expired = 0;
            if expire_trash {
                let ids = expired_trash(s, (s.clock)(), heads);
                expired = ids.len();
                if !ids.is_empty() {
                    let ops = ids
                        .into_iter()
                        .map(|(id, _)| Operation::new(OpKind::Purge, id))
                        .collect();
                    s.commit(ops, &[]).map_err(|e| e.message)?;
                }
            }
            // Previews and streaming copies of purged versions go at once:
            // the purge is signed and final.
            let purged: Vec<Id> = s
                .catalog
                .nodes
                .values()
                .flat_map(|n| &n.versions)
                .filter(|v| v.purged)
                .map(|v| v.version_id)
                .collect();
            if !purged.is_empty() {
                remote
                    .drop_derivatives(vault, &purged)
                    .map_err(|e| e.message)?;
            }
            let dead = removable(s, remote)?;
            if dead.is_empty() {
                return Ok(json!({ "plan": null, "expiredFromTrash": expired,
                                  "message": "no object is unreferenced; nothing to delete" }));
            }
            let coverage = remote.coverage(vault).map_err(|e| e.message)?;
            let (number, digest) = s.head();
            // Every copy of an object is in the same plan.
            let objects: Vec<_> = dead.iter().collect();
            let mut plans = Vec::new();
            for part in objects.chunks((PLAN_LOCATORS / coverage.targets.len().max(1)).max(1)) {
                let mut locators = Vec::new();
                for t in &coverage.targets {
                    for (object, seg) in part {
                        locators.push(Locator {
                            target_id: t.target_id.clone(),
                            key: layout::object_key(&vault, object),
                            length: seg.ciphertext_length,
                            digest: seg.ciphertext_digest,
                        });
                    }
                }
                let plan = DeletionPlan {
                    vault_id: vault,
                    plan_id: Id::random(),
                    number,
                    revision_digest: digest,
                    signer_device: s.state.device(),
                    created_at: (s.clock)(),
                    reason: if expired > 0 {
                        "trash expiry and purged versions"
                    } else {
                        "purged versions"
                    }
                    .into(),
                    locators,
                };
                let (bytes, sig) = plan.sign(&s.keys.device);
                plans.push(
                    remote
                        .submit_plan(vault, &bytes, &sig)
                        .map_err(|e| e.message)?,
                );
            }
            Ok(json!({ "plan": plans[0], "plans": plans.len(), "expiredFromTrash": expired }))
        })
    }

    pub fn gc_list(&self) -> Result<Value, String> {
        self.reading(|s, remote| {
            let p = remote.plans(s.state.vault()).map_err(|e| e.message)?;
            // `automatic` is the last daily cleanup of this computer.
            Ok(json!({ "plans": p.plans, "halted": p.halted, "automatic": self.note("cleanup") }))
        })
    }

    pub fn gc_cancel(&self, plan: &str) -> Result<Value, String> {
        self.reading(|s, remote| {
            let p = remote
                .cancel_plan(s.state.vault(), plan)
                .map_err(|e| e.message)?;
            Ok(json!({ "plan": p }))
        })
    }
}
