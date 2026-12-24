//! The cleanup that an owner device plans: what was in the trash for longer
//! than the trash period is purged in one signed revision, and a signed
//! deletion plan names every object that only purged versions use. The
//! browser and the desktop daemon run the same code.

use std::collections::{BTreeMap, BTreeSet};

use drive_archive::catalog::VersionEntry;
use drive_archive::model::{OpKind, Operation, SegmentRef};
use drive_archive::ArchiveError;
use drive_archive::{layout, Id};
use drive_client::view::{above, commit_all, top_items, trash_times, TRASH_DAYS};
use drive_client::{Result, Session};
use drive_protocol as wire;
use drive_protocol::plan::{DeletionPlan, Locator};

use crate::limit::{self, Keep, Limit};
use crate::RemoteStore;

/// The most locators that the service takes in one plan.
const PLAN_LOCATORS: usize = 100_000;

/// The objects that only purged versions use, with their references.
pub fn unreferenced(s: &Session) -> BTreeMap<Id, SegmentRef> {
    objects_without(s, &BTreeSet::new(), &BTreeSet::new())
}

/// The same as if the nodes `gone`, with everything in them, and the versions
/// `old` were purged.
fn objects_without(
    s: &Session,
    gone: &BTreeSet<Id>,
    old: &BTreeSet<Id>,
) -> BTreeMap<Id, SegmentRef> {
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
                if v.purged || goes || old.contains(&v.version_id) {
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

/// When an item of the trash is old enough to go.
#[derive(Clone, Debug)]
pub struct Age {
    /// The trash period in seconds. A daily run also leaves a version that
    /// was replaced for as long, when the rule is a number of versions.
    pub period: u64,
    /// Heads that this device saw at earlier runs, each with its own time
    /// then. With a list, also an empty one, an item goes only when one of
    /// them had it in the trash, and is no older than the last that had not.
    pub seen: Option<Vec<(u64, u64)>>,
    /// How long ago this device must have seen a new version, in seconds,
    /// before a daily run lets it push an older one out.
    pub settled: u64,
}

impl Default for Age {
    fn default() -> Self {
        Self {
            period: TRASH_DAYS * 86400,
            seen: None,
            settled: 86400,
        }
    }
}

impl Age {
    /// When an item went to the trash at `revision`, or none when this
    /// device cannot vouch for it.
    fn since(&self, revision: u64, signed: u64) -> Option<u64> {
        let Some(seen) = &self.seen else {
            return Some(signed);
        };
        if !seen.iter().any(|(head, _)| *head >= revision) {
            return None;
        }
        let before = seen.iter().filter(|(head, _)| *head < revision);
        before.map(|(_, at)| *at).chain([signed]).max()
    }
}

/// The nodes that have been in trash longer than the trash period, without
/// those that go together with a folder among them.
pub fn expired_trash(s: &Session, age: &Age) -> Vec<Id> {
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
                .and_then(|at| age.since(*r, *at))
                .is_some_and(|at| now.saturating_sub(at) > age.period)
        })
        .map(|(id, _)| id)
        .collect();
    top_items(s, &old)
}

/// Those that this device also saw in the trash at least a day ago. A date
/// that another device signed is no reason to purge without a question.
fn expired_and_seen(s: &Session, age: &Age) -> Vec<Id> {
    let Some(seen) = s.state.seen_a_day_ago((s.clock)()) else {
        return Vec::new();
    };
    // A head of a history that was given up says nothing about this one.
    let known = s.history.chain.iter().any(|&i| {
        let n = &s.history.nodes[i];
        n.number == seen.number && n.digest.hex() == seen.digest
    });
    let mut out = expired_trash(s, age);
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
    /// Versions beyond the confirmed rule of the vault, with their files.
    pub versions: Vec<(Id, Id)>,
    /// The rule that waits for the owner, who has not seen yet what it takes.
    pub waits: Option<Limit>,
    /// Objects that no plan names yet.
    pub objects: BTreeMap<Id, SegmentRef>,
}

impl Outlook {
    /// The bytes of the vault that go away, counted once and not for each copy.
    pub fn bytes(&self) -> u64 {
        self.objects.values().map(|x| x.ciphertext_length).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.expired.is_empty() && self.versions.is_empty() && self.objects.is_empty()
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
    pub fn expired(self, s: &Session, age: &Age) -> Vec<Id> {
        match self {
            Self::Owner {
                expire_trash: false,
            } => Vec::new(),
            Self::Owner { expire_trash: true } => expired_trash(s, age),
            // A list of heads says more than a day: when the item was not there.
            Self::Daily if age.seen.is_some() => expired_trash(s, age),
            Self::Daily => expired_and_seen(s, age),
        }
    }

    /// The versions that this cleanup purges by the rule of the vault.
    pub fn beyond(self, s: &Session, keep: Keep, age: &Age) -> Vec<(Id, VersionEntry)> {
        match self {
            Self::Owner {
                expire_trash: false,
            } => Vec::new(),
            Self::Daily if age.seen.is_none() => {
                // What the state of the device remembers: heads that are
                // still part of the history.
                let known = |h: &&drive_client::state::SeenHead| {
                    let mut chain = s.history.chain.iter().map(|&i| &s.history.nodes[i]);
                    chain.any(|n| n.number == h.number && n.digest.hex() == h.digest)
                };
                let heads = s.state.seen_heads.iter().filter(known);
                let age = Age {
                    seen: Some(heads.map(|h| (h.number, h.at)).collect()),
                    ..age.clone()
                };
                limit::beyond(s, keep, &age)
            }
            _ => limit::beyond(s, keep, age),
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
        self.cleanup_outlook_at(s, trigger, &Age::default())
    }

    pub fn cleanup_outlook_at(&self, s: &Session, trigger: Trigger, age: &Age) -> Result<Outlook> {
        let rule = limit::limit(s)?;
        let expired = trigger.expired(s, age);
        let versions: Vec<(Id, Id)> = trigger
            .beyond(s, rule.active(), age)
            .into_iter()
            .map(|(node, v)| (node, v.version_id))
            .collect();
        let mut objects = objects_without(
            s,
            &expired.iter().copied().collect(),
            &versions.iter().map(|v| v.1).collect(),
        );
        if !objects.is_empty() {
            let plans = self.plans(s.state.vault())?;
            unplanned(s.state.vault(), &mut objects, &plans, trigger);
        }
        Ok(Outlook {
            expired,
            versions,
            waits: rule.waits().then_some(rule),
            objects,
        })
    }

    /// Purges what is past the trash period when asked to, and submits the
    /// signed plans for every object that nothing needs. The service runs
    /// each as a dry run first and executes it after the waiting period.
    pub fn clean_up(
        &self,
        s: &mut Session,
        trigger: Trigger,
    ) -> Result<(Outlook, Vec<wire::PlanInfo>)> {
        self.clean_up_at(s, trigger, &Age::default())
    }

    pub fn clean_up_at(
        &self,
        s: &mut Session,
        trigger: Trigger,
        age: &Age,
    ) -> Result<(Outlook, Vec<wire::PlanInfo>)> {
        let vault = s.state.vault();
        let rule = limit::limit(s)?;
        let (mut expired, mut versions) = (Vec::new(), Vec::new());
        loop {
            // Chosen again on every head that the revision is tried on.
            let (mut trash, mut old) = (Vec::new(), Vec::new());
            commit_all(s, &[], |s| {
                if limit::setting_id(s) != rule.id {
                    return Err(ArchiveError::invalid(
                        "another device changed how many versions the vault keeps; nothing was \
                         purged, try again",
                    ));
                }
                trash = trigger.expired(s, age);
                old = trigger.beyond(s, rule.active(), age);
                trash.truncate(limit::OPERATIONS);
                old.truncate(limit::OPERATIONS - trash.len());
                let whole = trash.iter().map(|id| Operation::new(OpKind::Purge, *id));
                Ok(whole.chain(limit::purges(&old)).collect())
            })?;
            if trash.is_empty() && old.is_empty() {
                break;
            }
            expired.append(&mut trash);
            versions.extend(old.into_iter().map(|(node, v)| (node, v.version_id)));
        }
        // Previews and streaming copies of purged versions go at once: the
        // purge is signed and final.
        self.drop_purged(s)?;
        let outlook = Outlook {
            expired,
            versions,
            ..self.cleanup_outlook_at(s, trigger, age)?
        };
        if outlook.objects.is_empty() {
            return Ok((outlook, Vec::new()));
        }
        // Nothing is ever deleted at a storage of the account itself.
        let mut targets = self.coverage(vault)?.targets;
        targets.retain(|t| t.role != "customer");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_vouches_only_for_what_it_saw() {
        let age = |seen: &[(u64, u64)]| Age {
            seen: Some(seen.to_vec()),
            ..Age::default()
        };
        // Trashed at revision 8, with a date of long ago.
        assert_eq!(age(&[]).since(8, 5), None);
        assert_eq!(age(&[(7, 1000)]).since(8, 5), None);
        assert_eq!(age(&[(8, 1000)]).since(8, 5), Some(5));
        assert_eq!(
            age(&[(6, 900), (7, 1000), (9, 1100)]).since(8, 5),
            Some(1000)
        );
        assert_eq!(age(&[(7, 1000), (9, 1100)]).since(8, 1050), Some(1050));
        assert_eq!(Age::default().since(8, 5), Some(5));
    }
}
