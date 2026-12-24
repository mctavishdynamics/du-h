//! The independent access check of a deployment profile: the device reads
//! a recovery root through a path that does not go through the service,
//! verifies its history from the trust anchor, finds the highest revision
//! whose records and objects the root holds, and authenticates a sample of
//! objects. The result feeds the independently recoverable flag, and the
//! device may report it to the service as a confirmation of coverage.

use std::collections::BTreeSet;

use drive_archive::archive::Archive;
use drive_archive::history::BranchSelector;
use drive_archive::source::Source;
use drive_archive::{layout, model, Digest};

use crate::session::Session;

/// What a check of one root found.
#[derive(Clone, Debug, Default)]
pub struct RootCheck {
    /// The verified head of the root's own history.
    pub root_head: u64,
    /// The highest revision up to which the root holds every revision,
    /// every manifest and every object that the device's catalog retains.
    pub covered: u64,
    pub covered_digest: Option<Digest>,
    /// Objects read and authenticated.
    pub sampled: u64,
    /// Objects that the root lacks below its head.
    pub missing: Vec<String>,
    /// Objects or records whose copy does not authenticate.
    pub damaged: Vec<String>,
    /// Why the check failed, if it did.
    pub problem: Option<String>,
}

impl RootCheck {
    /// The check passed: the root's history is the device's history, and
    /// every sampled object authenticated.
    pub fn passed(&self) -> bool {
        self.problem.is_none() && self.damaged.is_empty() && self.covered > 0
    }
}

/// A deterministic pick of `n` of `len` indexes, spread over the range and
/// shifted by `seed`, so that repeated checks sample different objects.
fn pick(len: usize, n: usize, seed: u64) -> Vec<usize> {
    if len <= n {
        return (0..len).collect();
    }
    let step = len as f64 / n as f64;
    let shift = (seed % len as u64) as usize;
    (0..n)
        .map(|i| ((i as f64 * step) as usize + shift) % len)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Checks `source` as a recovery root of the session's vault and samples
/// up to `sample` objects. The session should be reloaded first, so that
/// its verified head is at least the root's.
pub fn check_root(
    session: &Session,
    source: Box<dyn Source>,
    sample: usize,
    seed: u64,
) -> RootCheck {
    check_roots(session, vec![source], sample, seed)
}

/// Checks several roots as the one archive that they are together, where
/// each can hold a part of the objects. All of them must answer.
pub fn check_roots(
    session: &Session,
    sources: Vec<Box<dyn Source>>,
    sample: usize,
    seed: u64,
) -> RootCheck {
    let mut out = RootCheck::default();
    let anchor: [u8; 32] = match hex::decode(&session.state.trust_anchor)
        .ok()
        .and_then(|b| b.try_into().ok())
    {
        Some(a) => a,
        None => {
            out.problem = Some("the device state has no trust anchor".into());
            return out;
        }
    };
    let vault = session.state.vault();
    let archive = match Archive::load(sources, vault, &anchor) {
        Ok(a) => a,
        Err(f) => {
            out.problem = Some(format!("the root does not open: {}", f.error.message));
            return out;
        }
    };
    let history = archive.history(&BranchSelector::None);
    if history.unresolved_fork {
        out.problem = Some("the history in the root forks".into());
        return out;
    }
    let Some(head) = history.head() else {
        out.problem = Some("the root holds no verified revision".into());
        return out;
    };
    out.root_head = head.number;
    // The root's head must be on the device's own verified chain.
    let mine = session
        .history
        .chain
        .iter()
        .map(|&i| &session.history.nodes[i])
        .find(|n| n.number == head.number);
    match mine {
        Some(n) if n.digest == head.digest => {}
        Some(_) => {
            out.problem = Some(format!(
                "revision {} in the root is not the revision this device verified",
                head.number
            ));
            return out;
        }
        None => {
            out.problem = Some(format!(
                "the root holds revision {}, newer than this device's head {}; reload first",
                head.number,
                session.head().0
            ));
            return out;
        }
    }
    // Every retained version up to the head needs its manifest and every
    // object in the root; the first that lacks one bounds the coverage.
    let mut objects: BTreeSet<String> = BTreeSet::new();
    for source in &archive.sources {
        match source.list(&format!("{}{}", layout::OBJECTS_PREFIX, vault.hex())) {
            Ok(keys) => objects.extend(keys),
            Err(e) => {
                out.problem = Some(format!(
                    "the objects of the root do not list: {}",
                    e.message
                ));
                return out;
            }
        }
    }
    let mut covered = head.number;
    let mut segments: Vec<(u64, model::SegmentRef)> = Vec::new();
    for node in session.catalog.nodes.values() {
        for v in node
            .versions
            .iter()
            .filter(|v| !v.purged && v.revision <= head.number)
        {
            let Some(m) = archive.manifests.get(&v.manifest_digest) else {
                out.missing
                    .push(format!("manifest {}", v.manifest_digest.short()));
                covered = covered.min(v.revision.saturating_sub(1));
                continue;
            };
            for s in &m.manifest.segments {
                let key = layout::object_key(&vault, &s.object_id);
                if objects.contains(&key) {
                    segments.push((v.revision, s.clone()));
                } else {
                    out.missing.push(key);
                    covered = covered.min(v.revision.saturating_sub(1));
                }
            }
        }
    }
    segments.retain(|(r, _)| *r <= covered);
    for i in pick(segments.len(), sample, seed) {
        let (_, seg) = &segments[i];
        let fetch = archive.fetch_segment(seg);
        if fetch.bytes.is_some() {
            out.sampled += 1;
        } else {
            for (_, why) in fetch.damaged {
                out.damaged.push(format!(
                    "{}: {why}",
                    layout::object_key(&vault, &seg.object_id)
                ));
            }
            if let Some((_, why)) = fetch.unreadable.first() {
                out.problem = Some(format!("an object could not be read: {why}"));
            }
            if fetch.missing > 0 {
                out.missing.push(layout::object_key(&vault, &seg.object_id));
            }
        }
    }
    out.covered = covered;
    out.covered_digest = history
        .chain
        .iter()
        .map(|&i| &history.nodes[i])
        .find(|n| n.number == covered)
        .map(|n| n.digest);
    out
}

#[cfg(test)]
mod tests {
    use super::pick;

    #[test]
    fn picks_spread_and_shift() {
        assert_eq!(pick(3, 8, 0), vec![0, 1, 2]);
        let a = pick(100, 4, 0);
        assert_eq!(a, vec![0, 25, 50, 75]);
        let b = pick(100, 4, 7);
        assert_eq!(b, vec![7, 32, 57, 82]);
    }
}
