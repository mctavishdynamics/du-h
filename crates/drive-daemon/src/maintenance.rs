//! Maintenance on an owner device: purges, trash expiry and deletion
//! plans. The device computes from its verified catalog the objects that
//! only purged versions use, signs a plan for every locator of them, and
//! the service runs it as a dry run first.

use drive_archive::catalog::NodeKind;
use drive_archive::model::{OpKind, Operation};
pub use drive_remote::cleanup::unreferenced;
use drive_remote::cleanup::Trigger;
use serde_json::{json, Value};

use crate::daemon::Daemon;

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
            let (outlook, plans) = remote
                .clean_up(s, Trigger::Owner { expire_trash })
                .map_err(|e| e.message)?;
            let expired = outlook.expired.len();
            Ok(match plans.first() {
                None => json!({ "plan": null, "expiredFromTrash": expired,
                                "message": "no object is unreferenced; nothing to delete" }),
                Some(info) => json!({ "plan": info, "expiredFromTrash": expired }),
            })
        })
    }

    pub fn gc_list(&self) -> Result<Value, String> {
        self.reading(|s, remote| {
            let p = remote.plans(s.state.vault()).map_err(|e| e.message)?;
            Ok(json!({ "plans": p.plans, "halted": p.halted }))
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
