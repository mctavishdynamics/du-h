//! The rule of a vault for its earlier versions: what it says, what a
//! cleanup would take by it, and how the owner confirms it. The browser and
//! the desktop daemon run the same code.

use std::collections::HashSet;

use drive_archive::catalog::{Node, NodeKind, VersionEntry};
use drive_archive::model::{caps, OpKind, Operation, FLAG_SYSTEM};
use drive_archive::{ArchiveError, Digest, ErrorKind, Id};
use drive_client::media::RECIPES;
use drive_client::view::{commit_all, has_caps, times, trash_times, TRASH_DAYS};
use drive_client::{Result, Session, StagedVersion};
use serde_json::{json, Value};

use crate::cleanup::Age;
use crate::RemoteStore;

/// The file in the system folder that holds the rule.
pub const LIMIT_NAME: &str = "version-limit";
/// The operations of one signed revision.
pub(crate) const OPERATIONS: usize = 1000;
/// The most files that a preview names.
const LISTED: usize = 500;
const DAY: u64 = 86400;

/// How many earlier versions a vault keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Keep {
    #[default]
    All,
    /// The newest ones, the current one among them.
    Last(u64),
    /// Each until so many days after another one took its place.
    Days(u64),
}

impl Keep {
    /// The rule of `{"keep": "all" | "last" | "days", "n": number}`.
    pub fn parse(v: &Value) -> Result<Self> {
        let n = || {
            v["n"]
                .as_u64()
                .filter(|n| (1..=100_000).contains(n))
                .ok_or_else(|| ArchiveError::invalid("give a number from 1 to 100000"))
        };
        match v["keep"].as_str() {
            Some("all") => Ok(Self::All),
            Some("last") => Ok(Self::Last(n()?)),
            Some("days") => Ok(Self::Days(n()?)),
            _ => Err(ArchiveError::invalid("a rule is all, last or days")),
        }
    }

    pub fn json(self) -> Value {
        match self {
            Self::All => json!({ "keep": "all" }),
            Self::Last(n) => json!({ "keep": "last", "n": n }),
            Self::Days(n) => json!({ "keep": "days", "n": n }),
        }
    }
}

/// The rule as the vault holds it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limit {
    pub keep: Keep,
    /// The owner saw what goes and agreed. Without it nothing goes.
    pub confirmed: bool,
    /// The version that holds it, or none for the default.
    pub id: Option<Id>,
}

impl Limit {
    fn json(&self) -> Value {
        let mut v = self.keep.json();
        v["confirmed"] = json!(self.confirmed || self.keep == Keep::All);
        v["id"] = json!(self.id.map(|id| id.hex()));
        v
    }

    /// The rule that a cleanup follows.
    pub(crate) fn active(&self) -> Keep {
        if self.confirmed {
            self.keep
        } else {
            Keep::All
        }
    }

    /// The owner has not said yet whether this rule may purge.
    pub fn waits(&self) -> bool {
        !self.confirmed && self.keep != Keep::All
    }
}

/// A file of the clients in the system folder. Any device that contributes
/// can write there, so it counts only when a device that managed the vault
/// made its current version the current one.
pub(crate) fn system_file<'a>(s: &'a Session, name: &str) -> Option<(&'a Node, &'a VersionEntry)> {
    let managed = |n: &Node| {
        let at = s.history.at(n.current_since);
        at.is_some_and(|r| r.signer_caps & caps::MANAGE != 0)
    };
    s.catalog
        .children(s.state.system())
        .into_iter()
        .filter(|n| n.kind == NodeKind::File && n.name == name.as_bytes())
        .filter(|n| !n.purged && n.trashed.is_none() && managed(n))
        .filter_map(|n| Some((n, n.current_version()?)))
        .max_by_key(|(n, _)| (n.current_since, n.id))
}

/// The operation that makes a staged version the content of such a file.
pub(crate) fn put_system_file(s: &Session, name: &str, staged: &StagedVersion) -> Operation {
    let mut op = match system_file(s, name) {
        Some((n, _)) => Operation::new(OpKind::AddVersion, n.id),
        None => {
            let mut op = Operation::new(OpKind::CreateFile, Id::random());
            op.parent_id = Some(s.state.system());
            op.name = Some(name.as_bytes().to_vec());
            op.flags = FLAG_SYSTEM;
            op
        }
    };
    op.version_id = Some(staged.version_id);
    op.manifest_digest = Some(staged.manifest_digest);
    op
}

fn setting(s: &Session) -> Option<(&Node, &VersionEntry)> {
    system_file(s, LIMIT_NAME)
}

/// The version that holds the rule now.
pub(crate) fn setting_id(s: &Session) -> Option<Id> {
    setting(s).map(|(_, v)| v.version_id)
}

/// Reads the rule. One that no client understands keeps all; storage that
/// does not answer is an error.
pub fn limit(s: &Session) -> Result<Limit> {
    let Some((_, v)) = setting(s) else {
        return Ok(Limit::default());
    };
    let none = Limit {
        id: Some(v.version_id),
        ..Limit::default()
    };
    let bytes = match s.read_version(v) {
        Ok(b) => b,
        Err(e) if matches!(e.kind, ErrorKind::Access | ErrorKind::Missing) => {
            return Err(e.context("the rule for earlier versions cannot be read now"))
        }
        Err(_) => return Ok(none),
    };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(none);
    };
    Ok(match Keep::parse(&v) {
        Ok(keep) => Limit {
            keep,
            confirmed: v["confirmed"] == true,
            ..none
        },
        Err(_) => none,
    })
}

/// When this device can vouch that a version stopped being the current one
/// at `revision`, whatever date another device signed.
fn since(seen: &[(u64, u64)], revision: u64, signed: u64) -> Option<u64> {
    let after = seen.iter().filter(|(head, _)| *head >= revision);
    let first = after.map(|(_, at)| *at).min()?;
    let before = seen.iter().filter(|(head, _)| *head < revision);
    let last = before.map(|(_, at)| *at).max();
    Some(last.unwrap_or(first).max(signed))
}

/// The versions beyond a rule, oldest first in each file. With `age.seen` it
/// is the choice of a daily cleanup, which relies only on what this device
/// saw; without, that of a person who sees the dates.
pub fn beyond(s: &Session, keep: Keep, age: &Age) -> Vec<(Id, VersionEntry)> {
    if keep == Keep::All {
        return Vec::new();
    }
    let now = (s.clock)();
    let known = age.seen.as_ref().map(|seen| {
        let old = seen
            .iter()
            .filter(|x| now.saturating_sub(x.1) >= age.settled);
        old.map(|(head, _)| *head).max().unwrap_or(0)
    });
    // The newest head that this device saw before the trash period began.
    let long_known = age.seen.as_ref().map(|seen| {
        let old = seen.iter().filter(|x| now.saturating_sub(x.1) > age.period);
        old.map(|(head, _)| *head).max().unwrap_or(0)
    });
    let times = trash_times(s);
    // A flood of new versions takes nothing before the owner had the trash
    // period to see it. A person who confirms has the list before them.
    let replaced_long_ago = |v: &VersionEntry| match (long_known, v.replaced) {
        (None, _) => true,
        (Some(known), Some(r)) => {
            let signed = times.get(&r).copied();
            r <= known && signed.is_some_and(|at| now.saturating_sub(at) > age.period)
        }
        (Some(_), None) => false,
    };
    let system = s.catalog.system_area();
    let mut out = Vec::new();
    for n in s.catalog.nodes.values() {
        if n.versions.len() < 2 || n.purged || system.contains(&n.id) || s.catalog.in_trash(n.id) {
            continue;
        }
        let Some(current) = n.current_version() else {
            continue;
        };
        let settled = |revision: u64| known.is_none_or(|k| revision <= k);
        let mut room = match keep {
            Keep::Last(all) => all.saturating_sub(u64::from(settled(n_current(current, n)))),
            _ => 0,
        };
        let mut gone = Vec::new();
        for v in n.versions.iter().rev() {
            if v.purged || v.version_id == current.version_id {
                continue;
            }
            let goes = match keep {
                Keep::Last(_) if !settled(v.revision) => false,
                Keep::Last(_) if room > 0 => {
                    room -= 1;
                    false
                }
                Keep::Last(_) => replaced_long_ago(v),
                Keep::Days(days) => v
                    .replaced
                    .and_then(|r| {
                        let signed = *times.get(&r)?;
                        match &age.seen {
                            Some(seen) => since(seen, r, signed),
                            None => Some(signed),
                        }
                    })
                    .is_some_and(|at| now.saturating_sub(at) > days.saturating_mul(DAY)),
                Keep::All => false,
            };
            if goes {
                gone.push((n.id, v.clone()));
            }
        }
        out.extend(gone.into_iter().rev());
    }
    out
}

fn purge((node, v): &(Id, VersionEntry)) -> Operation {
    let mut op = Operation::new(OpKind::Purge, *node);
    op.version_id = Some(v.version_id);
    op
}

pub(crate) fn purges(list: &[(Id, VersionEntry)]) -> impl Iterator<Item = Operation> + '_ {
    list.iter().map(purge)
}

fn owner(s: &Session) -> Result<()> {
    if s.keys.owner.is_some() && has_caps(s, caps::MANAGE) {
        return Ok(());
    }
    Err(ArchiveError::auth(
        "only a device with full access sets how many versions the vault keeps",
    ))
}

/// What a rule would take now, as a person sees it before confirming.
fn outlook(s: &Session, limit: &Limit) -> Value {
    let list = beyond(s, limit.keep, &Age::default());
    let times = times(s);
    let stored = |v: &VersionEntry| -> u64 {
        let m = s.archive.manifests.get(&v.manifest_digest);
        m.map_or(0, |m| {
            m.manifest
                .segments
                .iter()
                .map(|x| x.ciphertext_length)
                .sum()
        })
    };
    let mut files: Vec<Value> = Vec::new();
    let (mut bytes, mut count, mut last) = (0, 0, None);
    for (node, v) in &list {
        let size = stored(v);
        bytes += size;
        if last != Some(*node) {
            last = Some(*node);
            count += 1;
            if files.len() < LISTED {
                files.push(
                    json!({ "id": node.hex(), "path": s.catalog.display_path(*node),
                                   "bytes": 0, "versions": [] }),
                );
            }
        }
        if count <= files.len() {
            let f = files.last_mut().expect("listed");
            f["bytes"] = json!(f["bytes"].as_u64().unwrap_or(0) + size);
            let entry = json!({ "version": v.version_id.hex(), "revision": v.revision,
                "at": times.get(&v.revision).map(|t| t.0), "bytes": size,
                "replacedAt": v.replaced.and_then(|r| times.get(&r)).map(|t| t.0) });
            f["versions"].as_array_mut().expect("a list").push(entry);
        }
    }
    // How long each version stays at least after another one replaced it,
    // when nobody confirms anything.
    let stays = match limit.keep {
        Keep::All => None,
        Keep::Last(_) => Some(TRASH_DAYS),
        Keep::Days(n) => Some(n),
    };
    json!({ "rule": limit.json(), "waits": limit.waits(), "head": s.head().0,
            "staysDays": stays,
            "versions": list.len(), "files": count, "bytes": bytes, "list": files })
}

fn store(s: &Session, keep: Keep, confirmed: bool) -> Result<StagedVersion> {
    let mut v = keep.json();
    v["confirmed"] = json!(confirmed);
    let now = (s.clock)() as i64 * 1_000_000_000;
    s.stage_bytes(v.to_string().as_bytes(), now, LIMIT_NAME)
}

/// Makes a staged version the rule.
fn put(s: &Session, staged: &StagedVersion) -> Operation {
    put_system_file(s, LIMIT_NAME, staged)
}

/// Sets the rule and answers what it would take. Nothing goes before
/// [`confirm`].
fn set(s: &mut Session, keep: Keep) -> Result<Value> {
    owner(s)?;
    let now = limit(s)?;
    if now.keep != keep {
        let staged = store(s, keep, keep == Keep::All)?;
        commit_all(s, std::slice::from_ref(&staged), |s| {
            owner(s)?;
            Ok(vec![put(s, &staged)])
        })?;
    }
    let now = limit(s)?;
    Ok(outlook(s, &now))
}

/// Confirms the rule that was shown, and purges what is beyond it now.
fn confirm(s: &mut Session, shown: Id) -> Result<Value> {
    owner(s)?;
    let changed = || {
        ArchiveError::invalid(
            "the rule changed since it was shown, maybe on another device; nothing was purged, \
             look at the new one",
        )
    };
    let rule = limit(s)?;
    if rule.id != Some(shown) {
        return Err(changed());
    }
    let mut purged = 0;
    if rule.waits() {
        let staged = store(s, rule.keep, true)?;
        commit_all(s, std::slice::from_ref(&staged), |s| {
            owner(s)?;
            if setting_id(s) != Some(shown) {
                return Err(changed());
            }
            let mut list = beyond(s, rule.keep, &Age::default());
            list.truncate(OPERATIONS);
            purged = list.len();
            Ok([put(s, &staged)].into_iter().chain(purges(&list)).collect())
        })?;
    }
    // The rest, when it is more than one revision holds.
    loop {
        let mut more = 0;
        let id = setting_id(s);
        commit_all(s, &[], |s| {
            if setting_id(s) != id {
                return Err(changed());
            }
            let mut list = beyond(s, rule.keep, &Age::default());
            list.truncate(OPERATIONS);
            more = list.len();
            Ok(purges(&list).collect())
        })?;
        purged += more;
        if more == 0 {
            break;
        }
    }
    Ok(json!({ "rule": limit(s)?.json(), "purged": purged, "revision": s.head().0 }))
}

/// Answers one operation of an interface; `Ok(None)` when it is none of
/// these.
///
/// - `versionLimit`: the rule, whether it waits, and what it would take.
/// - `previewVersionLimit` with `keep` and `n`: what another rule would take.
/// - `setVersionLimit` with `keep` and `n`: sets it, unconfirmed.
/// - `confirmVersionLimit` with the `id` of the rule that was shown.
pub fn answer(s: &mut Session, op: &str, req: &Value) -> Result<Option<Value>> {
    Ok(Some(match op {
        "versionLimit" | "previewVersionLimit" => return look(s, op, req),
        "setVersionLimit" => set(s, Keep::parse(req)?)?,
        "confirmVersionLimit" => {
            let id = req["id"]
                .as_str()
                .ok_or_else(|| ArchiveError::invalid("the request needs the id of the rule"))?;
            confirm(s, Id::parse_hex(id)?)?
        }
        _ => return Ok(None),
    }))
}

/// Those of [`answer`] that change nothing.
pub fn look(s: &Session, op: &str, req: &Value) -> Result<Option<Value>> {
    let limit = match op {
        "versionLimit" => limit(s)?,
        "previewVersionLimit" => Limit {
            keep: Keep::parse(req)?,
            ..Limit::default()
        },
        _ => return Ok(None),
    };
    Ok(Some(outlook(s, &limit)))
}

/// The purged versions that one request names, within the bound of its body.
const DROPPED: usize = 10_000;

impl RemoteStore {
    /// Takes the previews of purged versions away at the service, with the
    /// jobs that still wait to make some.
    pub fn drop_purged(&self, s: &Session) -> Result<()> {
        let nodes = s.catalog.nodes.values();
        let all = nodes.flat_map(|n| &n.versions).filter(|v| v.purged);
        self.drop_versions(s, &all.collect::<Vec<_>>())
    }

    /// The same for the versions that one purge took, at once.
    pub fn drop_purged_now(&self, s: &Session, gone: &[Id]) -> Result<()> {
        let gone: HashSet<Id> = gone.iter().copied().collect();
        let nodes = s.catalog.nodes.values();
        let all = nodes.flat_map(|n| &n.versions);
        let of: Vec<_> = all
            .filter(|v| v.purged && gone.contains(&v.version_id))
            .collect();
        self.drop_versions(s, &of)
    }

    fn drop_versions(&self, s: &Session, purged: &[&VersionEntry]) -> Result<()> {
        for some in purged.chunks(DROPPED) {
            let ids: Vec<Id> = some.iter().map(|v| v.version_id).collect();
            let jobs: Vec<Digest> = some
                .iter()
                .flat_map(|v| RECIPES.iter().map(|r| crate::media_job(v, *r).key()))
                .collect();
            self.drop_media(s.state.vault(), &ids, &jobs)?;
        }
        Ok(())
    }
}

/// The revision that decides whether a device saw the current version: a
/// version that was made current again counts from then.
fn n_current(current: &VersionEntry, n: &Node) -> u64 {
    current.revision.max(n.current_since)
}

#[cfg(test)]
mod tests {
    use super::since;

    #[test]
    fn a_signed_date_alone_ends_no_days() {
        // Replaced at revision 8, with a date of long ago.
        assert_eq!(since(&[], 8, 5), None);
        assert_eq!(since(&[(7, 1000)], 8, 5), None);
        // Seen before and after: not earlier than the last look before.
        assert_eq!(since(&[(7, 1000), (9, 2000)], 8, 5), Some(1000));
        // Only seen after: from the first look.
        assert_eq!(since(&[(8, 1000), (9, 2000)], 8, 5), Some(1000));
        assert_eq!(since(&[(7, 1000), (9, 2000)], 8, 1500), Some(1500));
    }
}
