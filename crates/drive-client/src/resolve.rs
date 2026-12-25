//! The decision of the owner on a history that forks, or that lost its end:
//! what there is to decide, and the signed continuation that says it.
//! Nothing here takes an older history for the present one: until an owner
//! device signed the continuation, no device opens the vault.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use drive_archive::archive::Archive;
use drive_archive::crypto::{self, Identity};
use drive_archive::encoding::MAX_RECORD_BYTES;
use drive_archive::history::{AuthorityState, BranchSelector, GrantState, History, TreeNode};
use drive_archive::model::{caps, AuthorityChange, Continuation, RevisionBody};
use drive_archive::{record, ArchiveError, Digest, ErrorKind, Id};
use serde_json::{json, Value};

use crate::session::{continuations, follows, keyring, Mode, SaveState};
use crate::state::{DeviceState, KnownGrant};
use crate::{epochs, Clock, Result, Session, Store};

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

/// A revision whose header verifies and that no reader can apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bad {
    pub revision: Head,
    /// The device that signed it.
    pub device: Id,
    pub reason: String,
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
    /// Nobody can apply the revision `bad`, so the history goes on from
    /// `head`, the one before it.
    Repair { head: Head, bad: Bad },
}

/// One way to go on.
struct Choice {
    keep: Head,
    abandon: Vec<Head>,
    bad: Option<Bad>,
    /// The state with the keys that belong to this branch.
    state: DeviceState,
    /// The tree with the chain that ends with `keep`.
    history: History,
}

/// A device whose removal a choice would undo.
struct Undone {
    device: Id,
    grants: Vec<Id>,
    owner: bool,
}

/// The words that the owner types to give up what a decision abandons.
pub fn confirmation(abandoned: &[Head]) -> String {
    let numbers: Vec<String> = abandoned.iter().map(|h| h.number.to_string()).collect();
    format!("abandon {}", numbers.join(" "))
}

/// The grants of a verified head, for the device state.
pub(crate) fn known_grants(state: &AuthorityState) -> Vec<KnownGrant> {
    let known = |(id, g): (&Id, &GrantState)| KnownGrant {
        grant_id: id.hex(),
        device_id: g.grant.device_id.hex(),
        owner: g.grant.capabilities & caps::MANAGE != 0,
        revoked: g.revoked_at.is_some(),
    };
    state.grants.iter().map(known).collect()
}

/// What a device can say about a history from the grants that it verified
/// before, also when the store does not show the branch that it knew.
pub(crate) struct Trust {
    /// The revisions of owner devices: known ones that were not removed, and
    /// those that one of them added.
    pub signers: HashSet<Digest>,
    /// The grants that somebody else recorded.
    distrusted: HashSet<Id>,
}

impl Trust {
    pub fn of(state: &DeviceState, archive: &Archive, history: &History) -> Self {
        let own = (state.device(), state.keys().ok().map(|k| k.device.public()));
        // A state of an older client has no memory of the grants, but the
        // tree may still hold the head that it verified.
        let last = state.head_digest();
        let found = history.nodes.iter().find(|n| n.digest == last);
        let grants = state
            .grants
            .clone()
            .or_else(|| found.map(|n| known_grants(&n.state)));
        let known: HashMap<Id, &KnownGrant> = grants
            .iter()
            .flatten()
            .filter_map(|g| Some((Id::parse_hex(&g.grant_id).ok()?, g)))
            .collect();
        let mut standing: HashSet<Id> = known
            .iter()
            .filter(|(_, g)| g.owner && !g.revoked)
            .map(|(id, _)| *id)
            .collect();
        let mut out = Self {
            signers: HashSet::new(),
            distrusted: HashSet::new(),
        };
        for node in history.chain.iter().map(|&i| &history.nodes[i]) {
            let Some(r) = archive.revisions.get(&node.digest) else {
                continue;
            };
            let (device, time) = (r.revision.signer_device, r.revision.created_at);
            let trusted = (device, Some(r.signer_key)) == own
                || node.state.grants.iter().any(|(id, g)| {
                    standing.contains(id)
                        && g.owns(device, &r.signer_key)
                        && g.valid(node.number, time)
                });
            let new = node
                .state
                .grants
                .iter()
                .filter(|(id, g)| g.from_revision == node.number && !known.contains_key(id))
                .map(|(id, _)| *id);
            if trusted {
                out.signers.insert(node.digest);
                standing.extend(new);
            } else if grants.is_some() {
                out.distrusted.extend(new);
            }
        }
        out
    }
}

/// Whether the history holds a new continuation for the head of this device
/// that this device does not accept.
pub(crate) fn refuses_continuation(
    state: &DeviceState,
    archive: &Archive,
    history: &History,
) -> bool {
    continuations(archive, history).any(|(digest, c)| {
        c.abandoned_number >= state.last_head_number && !state.continuations.contains(&digest.hex())
    })
}

fn load(store: &dyn Store, state: &DeviceState) -> Result<Archive> {
    let anchor: [u8; 32] = hex::decode(&state.trust_anchor)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| ArchiveError::malformed("state trust anchor"))?;
    Archive::load(vec![store.source()?], state.vault(), &anchor).map_err(|f| f.error)
}

fn head_of(n: &TreeNode) -> Head {
    Head {
        number: n.number,
        digest: n.digest,
    }
}

/// The part of a branch that every reader can apply.
fn good_part(
    store: &dyn Store,
    state: &DeviceState,
    archive: &Archive,
    tree: &History,
    end: &Digest,
) -> Result<Choice> {
    let history = tree.clone().ending_at(end);
    let mut state = state.clone();
    epochs::catch_up(store, &mut state, archive, &history)?;
    let ring = keyring(&state, &state.keys()?);
    let (_, stop) = archive.catalog(&history, &ring, None);
    let leaf = history
        .head()
        .map(head_of)
        .ok_or_else(|| ArchiveError::invalid("no revision of this vault verifies"))?;
    // A device without the keys cannot judge the revision.
    let stop = stop.filter(|s| s.error.kind == ErrorKind::Invalid && s.revision > 1);
    let Some(stop) = stop else {
        return Ok(Choice {
            keep: leaf,
            abandon: Vec::new(),
            bad: None,
            state,
            history,
        });
    };
    let at = |n: u64| history.at(n).map(head_of).ok_or_else(moved);
    let (keep, revision) = (at(stop.revision - 1)?, at(stop.revision)?);
    let history = history.ending_at(&keep.digest);
    epochs::settle(&mut state, archive, &history);
    Ok(Choice {
        bad: Some(Bad {
            device: archive.revisions[&revision.digest].revision.signer_device,
            revision,
            reason: stop.error.message,
        }),
        keep,
        abandon: vec![leaf],
        state,
        history,
    })
}

/// The ways to go on, each with everything that it gives up.
fn choices(
    store: &dyn Store,
    state: &DeviceState,
    archive: &Archive,
    tree: &History,
) -> Result<Vec<Choice>> {
    let live = tree.branches.iter().any(|b| !b.abandoned);
    let ends: Vec<Head> = tree
        .branches
        .iter()
        .filter(|b| !live || !b.abandoned)
        .map(|b| Head {
            number: b.head_number,
            digest: b.head_digest,
        })
        .collect();
    if ends.is_empty() {
        return Err(ArchiveError::invalid("no revision of this vault verifies"));
    }
    let mut out: Vec<Choice> = Vec::new();
    for end in &ends {
        let mut c = good_part(store, state, archive, tree, &end.digest)?;
        c.abandon = ends
            .iter()
            .filter(|e| e.digest != c.keep.digest)
            .cloned()
            .collect();
        let inside = |a: &Choice, b: &Choice| holds(&b.history, &a.keep.digest);
        // A branch that is good only up to the fork is no choice of its own.
        if let Some(longer) = out.iter_mut().find(|o| inside(&c, o)) {
            longer.bad = longer.bad.take().or(c.bad);
            continue;
        }
        while let Some(at) = out.iter().position(|o| inside(o, &c)) {
            let shorter = out.remove(at);
            c.bad = c.bad.or(shorter.bad);
        }
        out.push(c);
    }
    Ok(out)
}

fn holds(history: &History, digest: &Digest) -> bool {
    history
        .chain
        .iter()
        .any(|&i| history.nodes[i].digest == *digest)
}

/// What there is to decide, and the ways to go on.
fn plan(
    store: &dyn Store,
    state: &DeviceState,
    archive: &Archive,
) -> Result<(Decision, Vec<Choice>)> {
    let tree = archive.history(&BranchSelector::None);
    let mut all = choices(store, state, archive, &tree)?;
    if all.len() > 1 {
        let points = tree.branches.iter().filter(|b| !b.abandoned);
        let d = Decision::Fork {
            fork_point: points.map(|b| b.fork_point).min().unwrap_or(0),
            heads: all.iter().map(|c| c.keep.clone()).collect(),
        };
        return Ok((d, all));
    }
    let c = &mut all[0];
    let head = c.keep.clone();
    if !follows(state, archive, &c.history) {
        let lost = Head {
            number: state.last_head_number,
            digest: state.head_digest(),
        };
        if !c.abandon.contains(&lost) {
            c.abandon.insert(0, lost.clone());
        }
        return Ok((Decision::LostTail { head, lost }, all));
    }
    if c.abandon.is_empty() {
        return Ok((Decision::None, all));
    }
    let d = match &c.bad {
        Some(bad) => Decision::Repair {
            head,
            bad: bad.clone(),
        },
        // Every branch abandoned another one.
        None => Decision::Fork {
            fork_point: 0,
            heads: vec![head],
        },
    };
    Ok((d, all))
}

/// The devices that a choice gives access again although an owner removed
/// them, or that only a removed device added, and the one that signed a
/// revision which nobody can apply.
fn undone(before: &DeviceState, archive: &Archive, c: &Choice) -> Vec<Undone> {
    let Some(kept) = c.history.head() else {
        return Vec::new();
    };
    let mut out: BTreeMap<Id, Undone> = BTreeMap::new();
    let current = kept
        .state
        .grants
        .iter()
        .filter(|(_, g)| g.revoked_at.is_none() && g.grant.device_id != before.device());
    let mut gone: HashSet<Id> = before
        .grants
        .iter()
        .flatten()
        .filter(|g| g.revoked)
        .filter_map(|g| Id::parse_hex(&g.grant_id).ok())
        .collect();
    gone.extend(Trust::of(before, archive, &c.history).distrusted);
    for end in &c.abandon {
        let other = c.history.clone().ending_at(&end.digest);
        let Some(head) = other.head() else { continue };
        for (id, g) in &head.state.grants {
            // A removal by somebody who is no owner device here is none.
            let by = g.revoked_at.and_then(|n| other.at(n));
            let by = by.and_then(|n| archive.revisions.get(&n.digest));
            if by.is_some_and(|r| {
                kept.state.capabilities(
                    r.revision.signer_device,
                    &r.signer_key,
                    kept.number + 1,
                    r.revision.created_at,
                ) & caps::MANAGE
                    != 0
            }) {
                gone.insert(*id);
            }
        }
    }
    let bad = c.bad.as_ref().map(|b| b.device);
    for (id, g) in current {
        let device = g.grant.device_id;
        if gone.contains(id) || Some(device) == bad {
            let u = out.entry(device).or_insert(Undone {
                device,
                grants: Vec::new(),
                owner: false,
            });
            u.grants.push(*id);
            u.owner |= g.grant.capabilities & caps::MANAGE != 0;
        }
    }
    out.into_values().collect()
}

/// Whether this device can sign the choice, or why not.
fn can_sign(state: &DeviceState, archive: &Archive, c: &Choice, now: u64) -> Result<()> {
    let keys = c.state.keys()?;
    let me = (state.device(), keys.device.public());
    let owner = c.history.head().is_some_and(|h| {
        keys.owner.as_ref().map(|k| k.public()) == Some(h.state.owner_key)
            && h.state.capabilities(me.0, &me.1, h.number + 1, now) & caps::MANAGE != 0
    });
    if !owner {
        return Err(ArchiveError::auth(
            "only a device with full access resolves the history; open this on one",
        ));
    }
    let counts = |e: &Head| {
        c.history
            .may_abandon(&archive.revisions, me, now, &e.digest)
    };
    if !c.abandon.iter().all(counts) {
        return Err(ArchiveError::auth(
            "the history that you give up removed this device, so its decision does not count; use another device with full access, or name the branch in the recovery reader",
        ));
    }
    Ok(())
}

/// Reads the history and says what the owner has to decide, without opening
/// the vault.
pub fn examine(store: &dyn Store, state: &DeviceState) -> Result<Decision> {
    let archive = load(store, state)?;
    Ok(plan(store, state, &archive)?.0)
}

/// The answer of [`examine`] for the apps. Each choice says which revisions
/// it keeps and gives up, who signed them and when, which files changed in
/// them, which devices are removed with it, and the words that confirm it.
pub fn overview(store: &dyn Store, state: &DeviceState, clock: Clock) -> Result<Value> {
    let archive = load(store, state)?;
    let (decision, all) = plan(store, state, &archive)?;
    let head = |h: &Head| json!({ "revision": h.number, "digest": h.digest.hex() });
    let able = |c: &Choice| can_sign(state, &archive, c, clock());
    let last = Head {
        number: state.last_head_number,
        digest: state.head_digest(),
    };
    let from = match &decision {
        Decision::Fork { fork_point, .. } => *fork_point,
        _ => u64::MAX,
    };
    let list: Vec<Value> = all
        .iter()
        .map(|c| {
            let removes: Vec<Value> = undone(state, &archive, c)
                .iter()
                .map(|u| {
                    json!({ "device": u.device.hex(), "owner": u.owner,
                            "label": label(c, u.device) })
                })
                .collect();
            json!({
                "keep": head(&c.keep),
                "hasLast": holds(&c.history, &last.digest),
                "revisions": after(&archive, c, from),
                "abandon": c.abandon.iter().map(head).collect::<Vec<_>>(),
                "removes": removes,
                "confirm": confirmation(&c.abandon),
                "refused": able(c).err().map(|e| e.message),
            })
        })
        .collect();
    let mut v = json!({
        "kind": "none",
        "owner": all.iter().any(|c| able(c).is_ok()),
        "last": head(&last),
    });
    let kind = match &decision {
        Decision::None => return Ok(v),
        Decision::LostTail { .. } => {
            v["lastVerifiedAt"] = state.last_verified_at.into();
            "lost"
        }
        Decision::Fork { fork_point, .. } => {
            v["forkPoint"] = (*fork_point).into();
            "fork"
        }
        Decision::Repair { bad, .. } => {
            v["bad"] = json!({
                "revision": bad.revision.number, "digest": bad.revision.digest.hex(),
                "device": bad.device.hex(), "label": label(&all[0], bad.device),
                "reason": bad.reason,
            });
            "repair"
        }
    };
    v["kind"] = kind.into();
    v["choices"] = list.into();
    Ok(v)
}

/// The name of a device, when a key of this device opens it.
fn label(c: &Choice, device: Id) -> Option<String> {
    let keys = all_catalog_keys(&c.state);
    let open: Vec<&Identity> = keys.iter().collect();
    let grants = &c.history.head()?.state.grants;
    let sealed = grants.values().filter(|g| g.grant.device_id == device);
    let mut texts = sealed.filter_map(|g| crypto::open(&g.grant.label, &open, 4096).ok());
    texts
        .next()
        .map(|t| crate::sharing::Label::parse(&String::from_utf8_lossy(&t)).shown())
}

fn all_catalog_keys(state: &DeviceState) -> Vec<Identity> {
    let mut all = state.epochs();
    all.extend(state.set_aside.iter().cloned());
    all.iter()
        .filter_map(|e| Identity::parse(&e.catalog_key).ok())
        .collect()
}

/// The revisions of a branch after the fork, with the names of new files.
fn after(archive: &Archive, c: &Choice, fork: u64) -> Vec<Value> {
    let keys = all_catalog_keys(&c.state);
    let open: Vec<&Identity> = keys.iter().collect();
    let h = &c.history;
    h.chain
        .iter()
        .map(|&i| &h.nodes[i])
        .filter(|n| n.number > fork)
        .map(|n| {
            let r = &archive.revisions[&n.digest].revision;
            let body = crypto::open(&r.body, &open, MAX_RECORD_BYTES)
                .ok()
                .and_then(|plain| RevisionBody::decode(&plain).ok());
            let names: Vec<String> = body
                .iter()
                .flat_map(|b| &b.operations)
                .filter_map(|o| o.name.as_ref())
                .map(|n| String::from_utf8_lossy(n).into_owned())
                .collect();
            json!({ "revision": n.number, "device": r.signer_device.hex(),
                    "label": label(c, r.signer_device),
                    "createdAt": r.created_at, "names": names })
        })
        .collect()
}

/// Signs the decision of the owner: the history goes on from the branch
/// that ends with `keep`, and every other end is abandoned. `typed` is what
/// the owner typed and must be the confirmation of this very choice.
/// `lost` names an end that only another device saw, as that device shows
/// it. Records are never deleted, and readers list what was abandoned.
///
/// The first revision also removes every device again whose removal the
/// decision would undo, so no moment is left in which it has access. `save`
/// keeps the state with the new keys before that.
pub fn resolve_history(
    store: Arc<dyn Store>,
    state: DeviceState,
    clock: Clock,
    keep: Digest,
    lost: Option<Head>,
    typed: &str,
    save: Option<SaveState>,
) -> Result<Session> {
    let archive = load(store.as_ref(), &state)?;
    let (decision, all) = plan(store.as_ref(), &state, &archive)?;
    let mut choice = all
        .into_iter()
        .find(|c| c.keep.digest == keep)
        .ok_or_else(moved)?;
    match (&decision, lost) {
        (Decision::None, None) => {
            return Err(ArchiveError::invalid(
                "the history of this vault is in order; there is nothing to resolve",
            ))
        }
        (Decision::None, Some(lost)) => {
            if holds(&choice.history, &lost.digest) {
                return Err(ArchiveError::invalid(format!(
                    "revision {} is part of the history that you keep",
                    lost.number
                )));
            }
            choice.abandon = vec![lost];
        }
        _ => {}
    }
    if typed.trim() != confirmation(&choice.abandon) {
        return Err(ArchiveError::invalid(format!(
            "type \"{}\" to confirm; nothing was changed",
            confirmation(&choice.abandon)
        )));
    }
    can_sign(&state, &archive, &choice, clock())?;
    let again = undone(&state, &archive, &choice);
    // Whoever has the later owner key was removed with it, or was not: the
    // earlier one is not the secret of the present owner devices alone.
    let mut renew = again.iter().any(|u| u.owner)
        || (!state.owner_seed.is_empty() && state.owner_seed != choice.state.owner_seed);
    let vault_id = state.vault();
    let mut removals: Vec<AuthorityChange> = again
        .iter()
        .flat_map(|u| &u.grants)
        .map(|g| AuthorityChange::Revocation {
            vault_id,
            grant_id: *g,
        })
        .collect();
    let mut state = state;
    let mut next = state.next_keys.take();
    let mut kept = keep;
    for end in &choice.abandon {
        let mode = Mode {
            at: Some(kept),
            ..Default::default()
        };
        let mut s = Session::open_after(store.clone(), state, clock, None, &mode)?;
        s.save = save.clone();
        s.state.next_keys = next.take();
        if s.head().1 != kept {
            return Err(moved());
        }
        let continuation = Continuation {
            abandoned_number: end.number,
            abandoned_digest: end.digest,
        };
        kept = s.publish_continuation(
            continuation,
            std::mem::take(&mut removals),
            std::mem::take(&mut renew),
        )?;
        state = s.state;
    }
    let mut s = Session::open(store, state, clock)?;
    s.save = save;
    Ok(s)
}

/// The state with new keys for a decision that keeps `keep`, for a caller
/// that cannot save it in the middle of [`resolve_history`]. It saves this
/// state first, and then decides with it.
pub fn prepare(store: &dyn Store, state: &DeviceState, keep: Digest) -> Result<DeviceState> {
    let archive = load(store, state)?;
    let (_, all) = plan(store, state, &archive)?;
    let choice = all.iter().find(|c| c.keep.digest == keep);
    let choice = choice.ok_or_else(moved)?;
    let mut state = state.clone();
    state.retire_next_keys();
    state.next_keys = Some(epochs::new_keys(&archive, &choice.history)?);
    Ok(state)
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
