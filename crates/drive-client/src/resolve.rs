//! The decision of the owner on a history that forks, or that lost its end:
//! what there is to decide, and the signed continuation that says it.
//! Nothing here takes an older history for the present one: until an owner
//! device signed the continuation, no device opens the vault.

use std::sync::Arc;

use drive_archive::archive::Archive;
use drive_archive::encoding::MAX_RECORD_BYTES;
use drive_archive::history::{Branch, BranchSelector, History};
use drive_archive::model::{Continuation, RevisionBody};
use drive_archive::{record, ArchiveError, Digest, ErrorKind};
use serde_json::{json, Value};

use crate::session::{follows, Mode};
use crate::state::DeviceState;
use crate::{Clock, Result, Session, Store};

/// A revision that a history can end with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub number: u64,
    pub digest: Digest,
}

impl Head {
    /// A head as [`overview`] writes it, or none for null.
    pub fn of(v: &Value) -> Result<Option<Self>> {
        if v.is_null() {
            return Ok(None);
        }
        let bad = || ArchiveError::invalid("a lost end needs its revision and digest");
        Ok(Some(Self {
            number: v["revision"].as_u64().ok_or_else(bad)?,
            digest: Digest::parse_hex(v["digest"].as_str().ok_or_else(bad)?)?,
        }))
    }
}

/// What the owner has to decide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// The history is in order.
    None,
    /// The store lost the revisions after `head`, up to the one that this
    /// device verified.
    LostTail { head: Head, lost: Head },
    /// Several branches follow `fork_point`.
    Fork { fork_point: u64, heads: Vec<Head> },
}

/// The words that the owner types to give up what a decision abandons.
pub fn confirmation(abandoned: &[Head]) -> String {
    let numbers: Vec<String> = abandoned.iter().map(|h| h.number.to_string()).collect();
    format!("abandon {}", numbers.join(" "))
}

fn load(store: &dyn Store, state: &DeviceState) -> Result<Archive> {
    let anchor: [u8; 32] = hex::decode(&state.trust_anchor)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| ArchiveError::malformed("state trust anchor"))?;
    Archive::load(vec![store.source()?], state.vault(), &anchor).map_err(|f| f.error)
}

fn decide(state: &DeviceState, archive: &Archive, history: &History) -> Result<Decision> {
    if history.unresolved_fork {
        let live: Vec<&Branch> = history.branches.iter().filter(|b| !b.abandoned).collect();
        return Ok(Decision::Fork {
            fork_point: live.iter().map(|b| b.fork_point).min().unwrap_or(0),
            heads: live
                .iter()
                .map(|b| Head {
                    number: b.head_number,
                    digest: b.head_digest,
                })
                .collect(),
        });
    }
    let head = history
        .head()
        .ok_or_else(|| ArchiveError::invalid("no revision of this vault verifies"))?;
    if follows(state, archive, history) {
        return Ok(Decision::None);
    }
    Ok(Decision::LostTail {
        head: Head {
            number: head.number,
            digest: head.digest,
        },
        lost: Head {
            number: state.last_head_number,
            digest: state.head_digest(),
        },
    })
}

/// Reads the history and says what the owner has to decide, without opening
/// the vault.
pub fn examine(store: &dyn Store, state: &DeviceState) -> Result<Decision> {
    let archive = load(store, state)?;
    let history = archive.history(&BranchSelector::None);
    decide(state, &archive, &history)
}

/// The answer of [`examine`] for the apps. Each choice says which revisions
/// it keeps and gives up, who signed them and when, which files changed in
/// them, and the words that confirm it.
pub fn overview(store: &dyn Store, state: &DeviceState) -> Result<Value> {
    let archive = load(store, state)?;
    let history = archive.history(&BranchSelector::None);
    let head = |h: &Head| json!({ "revision": h.number, "digest": h.digest.hex() });
    let owner = !state.owner_seed.is_empty();
    let last = Head {
        number: state.last_head_number,
        digest: state.head_digest(),
    };
    Ok(match decide(state, &archive, &history)? {
        Decision::None => json!({ "kind": "none", "owner": owner, "last": head(&last) }),
        Decision::LostTail { head: h, lost } => json!({
            "kind": "lost", "owner": owner, "last": head(&last),
            "lastVerifiedAt": state.last_verified_at,
            "choices": [{
                "keep": head(&h), "abandon": [head(&lost)],
                "confirm": confirmation(std::slice::from_ref(&lost)),
            }],
        }),
        Decision::Fork { fork_point, heads } => {
            let choices: Vec<Value> = heads
                .iter()
                .map(|h| {
                    let others: Vec<Head> = heads.iter().filter(|o| *o != h).cloned().collect();
                    json!({
                        "keep": head(h),
                        "hasLast": contains(&archive, h, &last),
                        "revisions": after(state, &archive, h, fork_point),
                        "abandon": others.iter().map(head).collect::<Vec<_>>(),
                        "confirm": confirmation(&others),
                    })
                })
                .collect();
            json!({ "kind": "fork", "owner": owner, "last": head(&last),
                    "forkPoint": fork_point, "choices": choices })
        }
    })
}

fn branch(archive: &Archive, head: &Digest) -> History {
    archive.history(&BranchSelector::Digest(head.hex()))
}

fn contains(archive: &Archive, head: &Head, what: &Head) -> bool {
    let h = branch(archive, &head.digest);
    let found = h.chain.iter().any(|&i| h.nodes[i].digest == what.digest);
    found
}

/// The revisions of a branch after the fork, with the names of new files.
fn after(state: &DeviceState, archive: &Archive, head: &Head, fork: u64) -> Vec<Value> {
    let keys = state.keys().ok();
    let h = branch(archive, &head.digest);
    h.chain
        .iter()
        .map(|&i| &h.nodes[i])
        .filter(|n| n.number > fork)
        .map(|n| {
            let r = &archive.revisions[&n.digest].revision;
            let body = keys.as_ref().and_then(|k| {
                let mut open = vec![&k.catalog];
                open.extend(k.earlier.iter().map(|e| &e.2));
                let plain = drive_archive::crypto::open(&r.body, &open, MAX_RECORD_BYTES).ok()?;
                RevisionBody::decode(&plain).ok()
            });
            let names: Vec<String> = body
                .iter()
                .flat_map(|b| &b.operations)
                .filter_map(|o| o.name.as_ref())
                .map(|n| String::from_utf8_lossy(n).into_owned())
                .collect();
            json!({ "revision": n.number, "device": r.signer_device.hex(),
                    "createdAt": r.created_at, "names": names })
        })
        .collect()
}

/// Signs the decision of the owner: the history goes on from the branch
/// that ends with `keep`, and every other end is abandoned. `typed` is what
/// the owner typed and must be the confirmation of this very choice.
/// `lost` names an end that only another device saw, as that device shows
/// it. Records are never deleted, and readers list what was abandoned.
pub fn resolve_history(
    store: Arc<dyn Store>,
    state: DeviceState,
    clock: Clock,
    keep: Digest,
    lost: Option<Head>,
    typed: &str,
) -> Result<Session> {
    let abandoned = match (examine(store.as_ref(), &state)?, lost) {
        (Decision::Fork { heads, .. }, _) => {
            if !heads.iter().any(|h| h.digest == keep) {
                return Err(moved());
            }
            heads.into_iter().filter(|h| h.digest != keep).collect()
        }
        (Decision::LostTail { head, lost }, _) if head.digest == keep => vec![lost],
        (Decision::None, Some(lost)) => vec![lost],
        (Decision::None, None) => {
            return Err(ArchiveError::invalid(
                "the history of this vault is in order; there is nothing to resolve",
            ))
        }
        _ => return Err(moved()),
    };
    if typed.trim() != confirmation(&abandoned) {
        return Err(ArchiveError::invalid(format!(
            "type \"{}\" to confirm; nothing was changed",
            confirmation(&abandoned)
        )));
    }
    let mut kept = keep;
    for end in &abandoned {
        let mode = Mode {
            at: Some(kept),
            ..Default::default()
        };
        let mut s = Session::open_after(store.clone(), state.clone(), clock, None, &mode)?;
        let (number, digest) = s.head();
        if digest != kept {
            return Err(moved());
        }
        if s.keys.owner.is_none() {
            return Err(ArchiveError::auth(
                "only an owner device resolves the history; open this on one",
            ));
        }
        if contains(&s.archive, &Head { number, digest }, end) {
            return Err(ArchiveError::invalid(format!(
                "revision {} is part of the history that you keep",
                end.number
            )));
        }
        let continuation = Continuation {
            abandoned_number: end.number,
            abandoned_digest: end.digest,
        };
        kept = s.publish_continuation(continuation)?;
    }
    Session::open(store, state, clock)
}

fn moved() -> ArchiveError {
    ArchiveError::invalid("the history changed since it was shown; look at it again")
}

/// Whether the records above the head allow the head to be the present one.
/// A record that is damaged, or that follows revisions which are missing,
/// means that something newer exists and cannot be read here. A complete
/// revision of a signer without a grant means nothing: readers skip it.
pub(crate) fn check_end(archive: &Archive, history: &History) -> Result<()> {
    let newer = |kind: ErrorKind, number: u64| {
        kind == ErrorKind::Unsupported && number > history.head_number()
    };
    if archive
        .problems
        .iter()
        .any(|p| p.kind == ErrorKind::Unsupported)
        || history.rejected.iter().any(|r| newer(r.kind, r.number))
    {
        return Err(ArchiveError::unsupported(
            "this vault was changed by a newer version; update this app to open it",
        ));
    }
    let warning = |what: &str| {
        Err(ArchiveError::auth(format!(
            "security warning: {what}, so what this device could show is not the present state, and writing stops"
        )))
    };
    for p in &archive.problems {
        if !matches!(p.kind, ErrorKind::Malformed | ErrorKind::Authentication) {
            continue;
        }
        // Another damaged record costs only what it belongs to. A record
        // that shows no type any more can have been a revision.
        let bytes = archive
            .sources
            .iter()
            .find_map(|s| s.get(&p.key, MAX_RECORD_BYTES * 2).ok().flatten());
        let kind = bytes.and_then(|b| record::parse(&b).ok().map(|f| f.record_type));
        if kind.is_none_or(|k| k == record::RecordType::Revision) {
            return warning("a revision of the history is damaged");
        }
    }
    let known: std::collections::HashSet<Digest> = history
        .nodes
        .iter()
        .map(|n| n.digest)
        .chain(history.rejected.iter().map(|r| r.digest))
        .collect();
    let orphan = archive.revisions.values().any(|r| {
        r.revision.number > history.head_number()
            && !known.contains(&r.digest)
            && !archive.revisions.contains_key(&r.revision.predecessor)
    });
    if orphan {
        return warning("revisions of the history are missing");
    }
    Ok(())
}
