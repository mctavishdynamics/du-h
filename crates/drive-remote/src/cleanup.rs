//! The cleanup that an owner device plans: what was in the trash for longer
//! than the trash period is purged in one signed revision, and a signed
//! deletion plan names every object that only purged versions use. The
//! browser and the desktop daemon run the same code.

use std::collections::{BTreeMap, BTreeSet};

use drive_archive::model::{OpKind, Operation, SegmentRef};
use drive_archive::{layout, Id};
use drive_client::view::{above, top_items, trash_times, TRASH_DAYS};
use drive_client::{Result, Session};
use drive_protocol as wire;
use drive_protocol::plan::{DeletionPlan, Locator};

use crate::RemoteStore;

/// The most locators that the service takes in one plan.
const PLAN_LOCATORS: usize = 100_000;

/// The objects that only purged versions use, with their references.
pub fn unreferenced(s: &Session) -> BTreeMap<Id, SegmentRef> {
    objects_without(s, &BTreeSet::new())
}

/// The same as if the nodes `gone`, with everything in them, were purged.
fn objects_without(s: &Session, gone: &BTreeSet<Id>) -> BTreeMap<Id, SegmentRef> {
    let mut live = BTreeSet::new();
    let mut dead = BTreeMap::new();
    for node in s.catalog.nodes.values() {
        let goes = !gone.is_empty()
            && (gone.contains(&node.id) || above(s, node.id).any(|a| gone.contains(&a)));
        for v in &node.versions {
            let Some(m) = s.archive.manifests.get(&v.manifest_digest) else {
                continue;
            };
            for seg in &m.manifest.segments {
                if v.purged || goes {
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

/// The nodes that have been in trash longer than the trash period, without
/// those that go together with a folder among them.
pub fn expired_trash(s: &Session) -> Vec<Id> {
    let now = (s.clock)();
    let times = trash_times(s);
    let old: Vec<Id> = s
        .catalog
        .nodes
        .values()
        .filter(|n| !n.purged)
        .filter_map(|n| n.trashed.as_ref().map(|t| (n.id, t.revision)))
        .filter(|(_, r)| {
            times
                .get(r)
                .is_some_and(|at| now.saturating_sub(*at) > TRASH_DAYS * 86400)
        })
        .map(|(id, _)| id)
        .collect();
    top_items(s, &old)
}

/// Those that this device also saw in the trash at least a day ago. A date
/// that another device signed is no reason to purge without a question.
fn expired_and_seen(s: &Session) -> Vec<Id> {
    let Some(seen) = s.state.seen_a_day_ago((s.clock)()) else {
        return Vec::new();
    };
    // A head of a history that was given up says nothing about this one.
    let known = s.history.chain.iter().any(|&i| {
        let n = &s.history.nodes[i];
        n.number == seen.number && n.digest.hex() == seen.digest
    });
    let mut out = expired_trash(s);
    out.retain(|id| {
        let trashed = s.catalog.nodes.get(id).and_then(|n| n.trashed.as_ref());
        known && trashed.is_some_and(|t| t.revision <= seen.number)
    });
    out
}

/// What a cleanup would do now.
#[derive(Clone, Debug, Default)]
pub struct Outlook {
    /// Items that are past the trash period.
    pub expired: Vec<Id>,
    /// Objects that no plan names yet.
    pub objects: BTreeMap<Id, SegmentRef>,
}

impl Outlook {
    /// The bytes of the vault that go away, counted once and not for each copy.
    pub fn bytes(&self) -> u64 {
        self.objects.values().map(|x| x.ciphertext_length).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.expired.is_empty() && self.objects.is_empty()
    }
}

/// Who wants a cleanup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// The owner, now. It may leave the trash as it is.
    Owner { expire_trash: bool },
    /// The daily check of an open owner device.
    Daily,
}

impl Trigger {
    /// What this cleanup purges from the trash.
    pub fn expired(self, s: &Session) -> Vec<Id> {
        match self {
            Self::Owner {
                expire_trash: false,
            } => Vec::new(),
            Self::Owner { expire_trash: true } => expired_trash(s),
            Self::Daily => expired_and_seen(s),
        }
    }
}

/// Drops what a plan that waits, runs or is done names already.
fn unplanned(
    vault: Id,
    objects: &mut BTreeMap<Id, SegmentRef>,
    plans: &wire::Plans,
    trigger: Trigger,
) {
    let named: BTreeSet<&str> = plans
        .plans
        .iter()
        .filter(|p| match p.state.as_str() {
            "pending" | "executing" | "done" => true,
            // Who canceled a plan does not want it back the next day.
            "canceled" => trigger == Trigger::Daily,
            _ => false,
        })
        .flat_map(|p| &p.report.delete)
        .map(|l| l.key.as_str())
        .collect();
    objects.retain(|id, _| !named.contains(layout::object_key(&vault, id).as_str()));
}

impl RemoteStore {
    /// Computes what a cleanup would do, and changes nothing.
    pub fn cleanup_outlook(&self, s: &Session, trigger: Trigger) -> Result<Outlook> {
        let expired = trigger.expired(s);
        let mut objects = objects_without(s, &expired.iter().copied().collect());
        if !objects.is_empty() {
            let plans = self.plans(s.state.vault())?;
            unplanned(s.state.vault(), &mut objects, &plans, trigger);
        }
        Ok(Outlook { expired, objects })
    }

    /// Purges what is past the trash period when asked to, and submits the
    /// signed plans for every object that nothing needs. The service runs
    /// each as a dry run first and executes it after the waiting period.
    pub fn clean_up(
        &self,
        s: &mut Session,
        trigger: Trigger,
    ) -> Result<(Outlook, Vec<wire::PlanInfo>)> {
        let vault = s.state.vault();
        let expired = trigger.expired(s);
        if !expired.is_empty() {
            let ops = expired
                .iter()
                .map(|id| Operation::new(OpKind::Purge, *id))
                .collect();
            s.commit(ops, &[])?;
        }
        // Previews and streaming copies of purged versions go at once: the
        // purge is signed and final.
        let purged: Vec<Id> = s
            .catalog
            .nodes
            .values()
            .flat_map(|n| &n.versions)
            .filter(|v| v.purged)
            .map(|v| v.version_id)
            .collect();
        if !purged.is_empty() {
            self.drop_derivatives(vault, &purged)?;
        }
        let outlook = Outlook {
            objects: self.cleanup_outlook(s, trigger)?.objects,
            expired,
        };
        if outlook.objects.is_empty() {
            return Ok((outlook, Vec::new()));
        }
        let targets = self.coverage(vault)?.targets;
        let (number, digest) = s.head();
        let reason = if outlook.expired.is_empty() {
            "purged versions"
        } else {
            "trash expiry and purged versions"
        };
        let objects: Vec<_> = outlook.objects.iter().collect();
        let mut plans = Vec::new();
        for some in objects.chunks((PLAN_LOCATORS / targets.len().max(1)).max(1)) {
            let locators = targets
                .iter()
                .flat_map(|t| {
                    some.iter().map(|(object, seg)| Locator {
                        target_id: t.target_id.clone(),
                        key: layout::object_key(&vault, object),
                        length: seg.ciphertext_length,
                        digest: seg.ciphertext_digest,
                    })
                })
                .collect();
            let plan = DeletionPlan {
                vault_id: vault,
                plan_id: Id::random(),
                number,
                revision_digest: digest,
                signer_device: s.state.device(),
                created_at: (s.clock)(),
                reason: reason.into(),
                locators,
            };
            let (bytes, sig) = plan.sign(&s.keys.device);
            plans.push(self.submit_plan(vault, &bytes, &sig)?);
        }
        Ok((outlook, plans))
    }
}
