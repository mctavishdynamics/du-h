//! Maintenance on an owner device: purges, trash expiry and deletion
//! plans. The device computes from its verified catalog the objects that
//! only purged versions use, signs a plan for every locator of them, and
//! the service runs it as a dry run first.

use std::collections::{BTreeMap, BTreeSet};

use drive_archive::catalog::NodeKind;
use drive_archive::model::{OpKind, Operation, SegmentRef};
use drive_archive::{layout, Id};
use drive_client::Session;
use drive_protocol::plan::{DeletionPlan, Locator};
use serde_json::{json, Value};

use crate::daemon::Daemon;

/// The trash period of the retention defaults.
pub const TRASH_DAYS: u64 = 30;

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

/// The nodes that have been in trash longer than the trash period.
fn expired_trash(s: &Session, now: u64) -> Vec<Id> {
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
        .filter(|(_, r)| {
            created
                .get(r)
                .is_some_and(|at| now.saturating_sub(*at) > TRASH_DAYS * 86400)
        })
        .map(|(id, _)| id)
        .collect()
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

    /// Computes, signs and submits a deletion plan for every object that
    /// only purged versions use; with `expire_trash`, first purges what has
    /// been in trash longer than the trash period. The answer is the dry run.
    pub fn gc_plan(&self, expire_trash: bool) -> Result<Value, String> {
        self.owner_session(|s, remote| {
            let vault = s.state.vault();
            let mut expired = 0;
            if expire_trash {
                let ids = expired_trash(s, (s.clock)());
                expired = ids.len();
                if !ids.is_empty() {
                    let ops = ids
                        .into_iter()
                        .map(|id| Operation::new(OpKind::Purge, id))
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
            let dead = unreferenced(s);
            if dead.is_empty() {
                return Ok(json!({ "plan": null, "expiredFromTrash": expired,
                                  "message": "no object is unreferenced; nothing to delete" }));
            }
            let coverage = remote.coverage(vault).map_err(|e| e.message)?;
            let mut locators = Vec::new();
            for t in &coverage.targets {
                for (object, seg) in &dead {
                    locators.push(Locator {
                        target_id: t.target_id.clone(),
                        key: layout::object_key(&vault, object),
                        length: seg.ciphertext_length,
                        digest: seg.ciphertext_digest,
                    });
                }
            }
            let (number, digest) = s.head();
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
            let info = remote
                .submit_plan(vault, &bytes, &sig)
                .map_err(|e| e.message)?;
            Ok(json!({ "plan": info, "expiredFromTrash": expired }))
        })
    }

    pub fn gc_list(&self) -> Result<Value, String> {
        self.owner_session(|s, remote| {
            let p = remote.plans(s.state.vault()).map_err(|e| e.message)?;
            Ok(json!({ "plans": p.plans, "halted": p.halted }))
        })
    }

    pub fn gc_cancel(&self, plan: &str) -> Result<Value, String> {
        self.owner_session(|s, remote| {
            let p = remote
                .cancel_plan(s.state.vault(), plan)
                .map_err(|e| e.message)?;
            Ok(json!({ "plan": p }))
        })
    }
}
