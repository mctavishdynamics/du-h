//! Maintenance on an owner device: purges, trash expiry and deletion
//! plans. The device computes from its verified catalog the objects that
//! only purged versions use, signs a plan for every locator of them, and
//! the service runs it as a dry run first.

use std::collections::HashSet;
use std::sync::Arc;

use drive_archive::catalog::NodeKind;
use drive_archive::model::{caps, OpKind, Operation};
use drive_archive::Id;
use drive_client::view::{times, TRASH_DAYS};
use drive_client::Session;
pub use drive_remote::cleanup::unreferenced;
use drive_remote::cleanup::{Age, Trigger};
use drive_remote::limit::{self, Keep};
use drive_remote::RemoteStore;
use serde_json::{json, Value};

use crate::daemon::Daemon;

/// How often an owner device cleans up by itself.
const CLEANUP_EVERY: u64 = 86400;
/// The next try after a cleanup that did not come to its end.
const CLEANUP_RETRY: u64 = 3600;
/// The trash period and the time between two cleanups, in seconds.
fn periods() -> (u64, u64) {
    let given = crate::hook!("DRIVE_TEST_PERIODS").and_then(|v| {
        let (trash, every) = v.split_once(',')?;
        Some((trash.parse().ok()?, every.parse().ok()?))
    });
    given.unwrap_or((TRASH_DAYS * 86400, CLEANUP_EVERY))
}

fn age(seen: Option<Vec<(u64, u64)>>) -> Age {
    Age {
        period: periods().0,
        seen,
        settled: periods().1,
    }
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

/// The versions that are purged at the head of a session.
pub(crate) fn purged(s: &Session) -> HashSet<Id> {
    let all = s.catalog.nodes.values().flat_map(|n| &n.versions);
    all.filter(|v| v.purged).map(|v| v.version_id).collect()
}

/// Takes the previews of what was purged since away at once. When the
/// service does not answer, the next cleanup does it, and the answer is no.
pub(crate) fn drop_previews(s: &Session, remote: &RemoteStore, before: &HashSet<Id>) -> bool {
    let gone: Vec<Id> = purged(s).difference(before).copied().collect();
    if gone.is_empty() {
        return true;
    }
    let dropped = remote.drop_derivatives(s.state.vault(), &gone);
    if let Err(e) = &dropped {
        eprintln!("the previews of what was purged go with the next cleanup: {e}");
    }
    dropped.is_ok()
}

impl Daemon {
    /// Purges an item of the trash with its history, or one version
    /// committed at a revision. An item that is not in the trash is purged
    /// only when `live` asks for it. It needs manage and is one signed
    /// revision.
    pub fn purge(&self, path: &str, version: Option<u64>, live: bool) -> Result<Value, String> {
        self.owner_session(|s, remote| {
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
                // Without a current version a file is in the vault but no
                // download holds it, and nobody would notice.
                if node.current_version().is_some_and(|v| v.revision == rev) {
                    return Err(format!(
                        "revision {rev} is the current version of {path}. Make another one the \
                         current one first, or delete the file"
                    ));
                }
                let v = s.catalog.nodes[&id]
                    .versions
                    .iter()
                    .find(|v| v.revision == rev && !v.purged)
                    .ok_or_else(|| format!("{path} has no retained version from revision {rev}"))?;
                op.version_id = Some(v.version_id);
            }
            let before = purged(s);
            s.commit(vec![op], &[]).map_err(|e| e.message)?;
            let dropped = drop_previews(s, remote, &before);
            Ok(
                json!({ "revision": s.head().0, "path": path, "kind": kind, "was": place,
                       "version": version, "derivativesDropped": dropped }),
            )
        })
    }

    /// What [`Self::gc_plan`] would do now, and changes nothing: what it
    /// would purge from the trash, and what is ready to be deleted.
    pub fn gc_preview(&self, expire_trash: bool) -> Result<Value, String> {
        let trigger = Trigger::Owner { expire_trash };
        self.reading(|s, remote| {
            let o = remote
                .cleanup_outlook_at(s, trigger, &age(None))
                .map_err(|e| e.message)?;
            let times = times(s);
            let list: Vec<Value> = o
                .expired
                .iter()
                .map(|id| {
                    let n = &s.catalog.nodes[id];
                    let t = n.trashed.as_ref();
                    let folder = t
                        .map(|t| s.catalog.display_path(t.original_parent))
                        .unwrap_or_default();
                    json!({
                        "id": id.hex(), "bytes": bytes_below(s, *id),
                        "at": t.and_then(|t| times.get(&t.revision)).map(|t| t.0),
                        "path": format!("{}/{}", folder.trim_end_matches('/'), n.name_text()),
                        "kind": if n.kind == NodeKind::Folder { "folder" } else { "file" },
                    })
                })
                .collect();
            // What the storage gives back, also that of the listed items.
            Ok(
                json!({ "preview": true, "expiring": list, "versions": o.versions.len(),
                       "limitWaits": o.waits.is_some(), "objects": o.objects.len(),
                       "bytes": o.bytes() }),
            )
        })
    }

    /// Computes, signs and submits a deletion plan for every object that
    /// only purged versions use; with `expire_trash`, first purges what has
    /// been in trash longer than the trash period. The answer is the dry run.
    pub fn gc_plan(&self, expire_trash: bool) -> Result<Value, String> {
        self.clean(Trigger::Owner { expire_trash }, &age(None))
    }

    /// How many earlier versions the vault keeps; with `keep`, what another
    /// rule would take. See [`drive_remote::limit::answer`].
    pub fn version_limit(&self, req: &Value) -> Result<Value, String> {
        let op = match req["keep"].is_null() {
            true => "versionLimit",
            false => "previewVersionLimit",
        };
        self.reading(|s, _| {
            let r = limit::look(s, op, req).map_err(|e| e.message)?;
            Ok(r.expect("a known operation"))
        })
    }

    /// Sets the rule for earlier versions, which purges nothing before
    /// [`Self::confirm_version_limit`].
    pub fn set_version_limit(&self, req: &Value) -> Result<Value, String> {
        self.change_limit("setVersionLimit", req)
    }

    pub fn confirm_version_limit(&self, req: &Value) -> Result<Value, String> {
        self.change_limit("confirmVersionLimit", req)
    }

    fn change_limit(&self, op: &str, req: &Value) -> Result<Value, String> {
        let r = self.owner_session(|s, _| {
            let r = limit::answer(s, op, req).map_err(|e| e.message)?;
            Ok(r.expect("a known operation"))
        })?;
        // The last cleanup spoke of the rule before.
        let mut last = self.note("cleanup");
        if last.is_object() {
            last["limitWaits"] = json!(r["waits"] == true);
            self.set_note("cleanup", &last)?;
        }
        Ok(r)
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
                let cleaned = me.clean_by_itself(now);
                crate::hooks::done("cleanup");
                match cleaned {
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
            let age = age(Some(heads.clone()));
            let outlook = remote
                .cleanup_outlook_at(s, Trigger::Daily, &age)
                .map_err(|e| e.message)?;
            let work = !outlook.is_empty();
            heads.push((s.head().0, now));
            // The newest one from before the longest period is enough.
            let keep = limit::limit(s).map_err(|e| e.message)?.keep;
            let longest = match keep {
                Keep::Days(n) => periods().0.max(n.saturating_mul(86400)),
                _ => periods().0,
            };
            let old = heads.partition_point(|(_, at)| now.saturating_sub(*at) > longest);
            heads.drain(..old.saturating_sub(1));
            self.set_note("heads", &json!(heads))?;
            Ok(Some((
                p.halted.or(open.then(|| "a plan is open".into())),
                work,
                age,
                outlook.waits.is_some(),
            )))
        })?;
        let waits = matches!(seen, Some((.., true)));
        let done = match seen {
            None => return Ok(None),
            Some((Some(why), true, ..)) => json!({ "waits": why }),
            Some((None, true, age, _)) => {
                let r = self.clean(Trigger::Daily, &age)?;
                json!({ "expiredFromTrash": r["expiredFromTrash"],
                        "purgedVersions": r["purgedVersions"], "plan": r["plan"]["planId"] })
            }
            Some((_, false, ..)) => {
                json!({ "expiredFromTrash": 0, "purgedVersions": 0, "plan": null })
            }
        };
        let mut done = done;
        done["limitWaits"] = json!(waits);
        Ok(Some(done))
    }

    fn clean(&self, trigger: Trigger, age: &Age) -> Result<Value, String> {
        self.owner_session(|s, remote| {
            let (outlook, plans) = remote.clean_up_at(s, trigger, age).map_err(|e| e.message)?;
            let expired = outlook.expired.len();
            let old = outlook.versions.len();
            Ok(match plans.first() {
                None => json!({ "plan": null, "expiredFromTrash": expired, "purgedVersions": old,
                                "message": "no object is unreferenced; nothing to delete" }),
                Some(info) => json!({ "plan": info, "plans": plans.len(),
                                      "expiredFromTrash": expired, "purgedVersions": old }),
            })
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
