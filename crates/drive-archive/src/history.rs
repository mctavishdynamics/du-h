//! History verification from the pinned trust anchor.
//!
//! The verifier builds the tree of every revision that chains from the
//! bootstrap and verifies, with the authority state along each path. One
//! branch is the history; several branches are a fork, unless signed
//! continuations abandon all but one, or the caller selects one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use crate::error::{ArchiveError, ErrorKind};
use crate::model::{caps, AuthorityChange, Bootstrap, Grant, OpenedRevision, SignedAuthority};
use crate::{Digest, Id};

/// A grant as the history recorded it.
#[derive(Clone, Debug)]
pub struct GrantState {
    pub grant: Grant,
    /// The revision that recorded the grant.
    pub from_revision: u64,
    /// The revision that recorded its revocation.
    pub revoked_at: Option<u64>,
}

impl GrantState {
    /// Whether the grant is valid for a record at revision `number` that
    /// was created at `time`.
    pub fn valid(&self, number: u64, time: u64) -> bool {
        self.from_revision <= number
            && self.revoked_at.is_none_or(|r| number <= r)
            && (self.grant.expiry_revision == 0 || number <= self.grant.expiry_revision)
            && (self.grant.expiry_time == 0 || time <= self.grant.expiry_time)
    }

    /// Whether the grant gives manage to this device and key.
    pub fn owns(&self, device: Id, key: &[u8; 32]) -> bool {
        self.grant.capabilities & caps::MANAGE != 0
            && self.grant.device_id == device
            && &self.grant.device_signing_key == key
    }
}

/// Revision records that verified on their own, by digest.
pub type Revisions = HashMap<Digest, Arc<OpenedRevision>>;

/// The authority of a vault at one point of its history.
#[derive(Clone, Debug)]
pub struct AuthorityState {
    pub owner_key: [u8; 32],
    pub grants: BTreeMap<Id, GrantState>,
    pub recovery_pins: BTreeMap<u64, String>,
    pub witness_keys: Vec<[u8; 32]>,
    /// Tolerated malicious witnesses and the cosignature threshold.
    pub witness_policy: Option<(u64, u64)>,
    /// The vault scope, from the first revision.
    pub vault_scope: Option<Id>,
    /// The access epoch of the latest revision. None before the first one.
    pub access_epoch: Option<u64>,
}

impl AuthorityState {
    pub fn initial(bootstrap: &Bootstrap) -> Self {
        let mut recovery_pins = BTreeMap::new();
        recovery_pins.insert(
            bootstrap.recovery_epoch,
            bootstrap.recovery_recipient.clone(),
        );
        Self {
            owner_key: bootstrap.trust_anchor,
            grants: BTreeMap::new(),
            recovery_pins,
            witness_keys: Vec::new(),
            witness_policy: None,
            vault_scope: None,
            access_epoch: None,
        }
    }

    /// The capabilities that `device`, signing with `key`, holds over the
    /// vault scope at revision `number` created at `time`.
    pub fn capabilities(&self, device: Id, key: &[u8; 32], number: u64, time: u64) -> u64 {
        let mut bits = 0;
        for g in self.grants.values() {
            let grant = &g.grant;
            if grant.device_id != device || &grant.device_signing_key != key {
                continue;
            }
            if Some(grant.scope_id) != self.vault_scope {
                continue;
            }
            if !g.valid(number, time) {
                continue;
            }
            bits |= grant.capabilities;
        }
        bits
    }

    /// The capabilities of a device in any grant that was ever valid, for
    /// records outside the chain such as checkpoints.
    pub fn device_key(&self, device: Id) -> Option<[u8; 32]> {
        self.grants
            .values()
            .find(|g| g.grant.device_id == device)
            .map(|g| g.grant.device_signing_key)
    }

    /// Applies the authority entries of one revision.
    pub fn apply(&mut self, revision: &OpenedRevision) -> Result<(), String> {
        let rev = &revision.revision;
        self.apply_entries(rev.vault_id, rev.number, &rev.authority)
    }

    /// Applies authority entries that revision `number` recorded.
    pub fn apply_entries(
        &mut self,
        vault_id: Id,
        number: u64,
        entries: &[SignedAuthority],
    ) -> Result<(), String> {
        for entry in entries {
            if entry.change.vault_id() != vault_id {
                return Err("an authority entry names another vault".into());
            }
            entry.verify().map_err(|e| e.message)?;
            if entry.signer_key != self.owner_key {
                return Err(format!(
                    "a {} entry is not signed by the owner key valid at revision {}",
                    AuthorityChange::kind_name(entry.change.kind()),
                    number
                ));
            }
            match &entry.change {
                AuthorityChange::Grant(grant) => {
                    if grant.capabilities & !caps::ALL != 0 {
                        return Err("a grant names unknown capabilities".into());
                    }
                    if self.grants.contains_key(&grant.grant_id) {
                        return Err("a grant identifier is reused".into());
                    }
                    self.grants.insert(
                        grant.grant_id,
                        GrantState {
                            grant: grant.clone(),
                            from_revision: number,
                            revoked_at: None,
                        },
                    );
                }
                AuthorityChange::Revocation { grant_id, .. } => {
                    let g = self
                        .grants
                        .get_mut(grant_id)
                        .ok_or("a revocation names an unknown grant")?;
                    if g.revoked_at.is_none() {
                        g.revoked_at = Some(number);
                    }
                }
                AuthorityChange::RecoveryPin {
                    recovery_epoch,
                    recipient,
                    ..
                } => {
                    crate::crypto::Recipient::parse(recipient).map_err(|e| e.message)?;
                    if let Some(existing) = self.recovery_pins.get(recovery_epoch) {
                        if existing != recipient {
                            return Err(format!("recovery epoch {recovery_epoch} is pinned twice to different recipients"));
                        }
                    }
                    self.recovery_pins
                        .insert(*recovery_epoch, recipient.clone());
                }
                AuthorityChange::SuccessorOwnerKey { key, .. } => {
                    self.owner_key = *key;
                }
                AuthorityChange::WitnessKey { key, .. } => {
                    if !self.witness_keys.contains(key) {
                        self.witness_keys.push(*key);
                    }
                }
                AuthorityChange::WitnessPolicy {
                    tolerated_malicious,
                    threshold,
                    ..
                } => {
                    let n = self.witness_keys.len() as u64;
                    let minimum = (n + tolerated_malicious + 1).div_ceil(2);
                    if *threshold < minimum || *threshold > n {
                        return Err(format!(
                            "witness threshold {threshold} is below the minimum {minimum} for {n} witnesses and {tolerated_malicious} tolerated malicious, or above {n}"
                        ));
                    }
                    self.witness_policy = Some((*tolerated_malicious, *threshold));
                }
            }
        }
        Ok(())
    }
}

/// A verified revision in the history tree.
#[derive(Clone, Debug)]
pub struct TreeNode {
    pub digest: Digest,
    pub number: u64,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// The authority after this revision. Revisions that do not change it
    /// share one.
    pub state: Arc<AuthorityState>,
    /// The capabilities of the signer of this revision.
    pub signer_caps: u64,
}

/// A record that was found but did not verify.
#[derive(Clone, Debug)]
pub struct Rejected {
    pub number: u64,
    pub digest: Digest,
    pub kind: ErrorKind,
    pub reason: String,
}

/// One head of the history tree.
#[derive(Clone, Debug)]
pub struct Branch {
    pub head_number: u64,
    pub head_digest: Digest,
    /// The number of the last revision that this branch shares with another.
    pub fork_point: u64,
    pub abandoned: bool,
}

/// The selection of a branch when the history forks.
#[derive(Clone, Debug, Default)]
pub enum BranchSelector {
    /// Stop and report every branch.
    #[default]
    None,
    /// The branch whose path holds a revision with this digest prefix, as
    /// hex.
    Digest(String),
}

/// The result of history verification.
#[derive(Clone, Debug)]
pub struct History {
    pub nodes: Vec<TreeNode>,
    /// Node indexes from revision 1 to the selected head. Empty when no
    /// revision verified or the fork is unresolved.
    pub chain: Vec<usize>,
    pub branches: Vec<Branch>,
    /// True when several branches remain and none was selected.
    pub unresolved_fork: bool,
    pub rejected: Vec<Rejected>,
    /// The highest revision number of any record that names this vault.
    pub highest_found: u64,
    /// The branch that the caller named does not select exactly one of the
    /// remaining heads. Nothing is selected then.
    pub branch_unknown: bool,
    /// Revisions whose continuation abandons nothing, because the branch
    /// that it names removed the signer.
    pub uncounted: Vec<Digest>,
    /// The revision of the snapshot that the history starts from, or 0. The
    /// chain then begins with that revision.
    pub base: u64,
}

/// The fewest hex digits that name a branch.
pub const MIN_BRANCH_DIGITS: usize = 8;

impl History {
    pub fn head(&self) -> Option<&TreeNode> {
        self.chain.last().map(|&i| &self.nodes[i])
    }

    /// The same history with the chain that ends with this revision, on
    /// whatever branch it is. The chain is empty when the tree lacks it.
    pub fn ending_at(mut self, digest: &Digest) -> Self {
        let end = (1..self.nodes.len()).find(|&i| self.nodes[i].digest == *digest);
        self.chain = end.map(|i| path(&self.nodes, i)).unwrap_or_default();
        self.unresolved_fork = false;
        self.branch_unknown = false;
        self
    }

    /// Whether a continuation that `device` signs on the head of this chain
    /// would count against the branch that ends with `end`.
    pub fn may_abandon(
        &self,
        revisions: &Revisions,
        device: (Id, [u8; 32]),
        time: u64,
        end: &Digest,
    ) -> bool {
        let find = |d: &Digest| self.nodes.iter().position(|n| n.digest == *d);
        match (self.chain.last(), find(end)) {
            (Some(&tip), Some(head)) => {
                let at = (self.nodes[tip].number + 1, time);
                stands(&self.nodes, revisions, tip, head, device, at)
            }
            // Nothing here speaks for a branch that no source holds.
            _ => true,
        }
    }

    /// The verified revision with this number on the selected chain, which
    /// starts at revision 1.
    pub fn at(&self, number: u64) -> Option<&TreeNode> {
        let index = usize::try_from(number.checked_sub(self.base.max(1))?).ok()?;
        let node = &self.nodes[*self.chain.get(index)?];
        (node.number == number).then_some(node)
    }

    pub fn head_number(&self) -> u64 {
        self.head().map_or(0, |n| n.number)
    }

    /// The authority at the selected head. Without one, that of the last
    /// revision that all heads share, or else the one at the start.
    pub fn settled_state(&self) -> &AuthorityState {
        if let Some(head) = self.head() {
            return &head.state;
        }
        let live = |b: &&Branch| !b.abandoned;
        let all = !self.branches.iter().any(|b| live(&b));
        let mut shared: Option<Vec<usize>> = None;
        for b in self.branches.iter().filter(|b| all || live(b)) {
            let end = self.nodes.iter().rposition(|n| n.digest == b.head_digest);
            let theirs = end.map(|i| path(&self.nodes, i)).unwrap_or_default();
            shared = Some(match shared {
                None => theirs,
                Some(s) => {
                    let same = s.iter().zip(&theirs).take_while(|(a, b)| a == b);
                    let n = same.count();
                    s[..n].to_vec()
                }
            });
        }
        let last = shared.and_then(|s| s.last().copied()).unwrap_or(0);
        &self.nodes[last].state
    }

    /// The authority at the selected head, or the initial authority.
    pub fn state_at(&self, number: u64) -> Option<&AuthorityState> {
        if number == 0 {
            return self.nodes.first().map(|n| &*n.state);
        }
        self.chain
            .iter()
            .map(|&i| &self.nodes[i])
            .find(|n| n.number == number)
            .map(|n| &*n.state)
    }

    /// Revision numbers that records name above the head but that are not
    /// on any verified branch.
    pub fn has_gap(&self) -> bool {
        let top = self
            .branches
            .iter()
            .map(|b| b.head_number)
            .max()
            .unwrap_or(self.base);
        self.highest_found > top
    }
}

impl History {
    /// The capabilities of the signer of each new revision, when these
    /// follow the head one after another and change neither the authority nor
    /// the epoch. None when only [`verify`] can judge them. `known` counts
    /// the revisions that this history was verified from.
    pub(crate) fn following(
        &self,
        bootstrap: &Bootstrap,
        news: &[Arc<OpenedRevision>],
        known: usize,
    ) -> Option<Vec<u64>> {
        // Every record that is known has its place in the tree, so none can
        // follow a new one.
        let whole = self.base == 0
            && self.nodes.len() == known + 1
            && self.rejected.is_empty()
            && self.uncounted.is_empty()
            && !self.unresolved_fork
            && !self.has_gap();
        let tip = &self.nodes[*self.chain.last().filter(|_| whole)?];
        if !tip.children.is_empty() {
            return None;
        }
        let state = &tip.state;
        let (mut digest, mut number) = (tip.digest, tip.number);
        let mut caps = Vec::with_capacity(news.len());
        for r in news {
            if r.revision.predecessor != digest
                || r.revision.continuation.is_some()
                || !r.revision.catalog_keys.is_empty()
            {
                return None;
            }
            match child_state(bootstrap, state, number, r) {
                Ok((after, c)) if Arc::ptr_eq(&after, state) => caps.push(c),
                _ => return None,
            }
            (digest, number) = (r.digest, r.revision.number);
        }
        Some(caps)
    }

    /// Takes over the revisions that [`History::following`] judged.
    pub(crate) fn append(&mut self, news: &[Arc<OpenedRevision>], caps: Vec<u64>) {
        let (Some(&tip), Some(last)) = (self.chain.last(), news.last()) else {
            return;
        };
        let state = self.nodes[tip].state.clone();
        let before = self.nodes[tip].digest;
        let mut parent = tip;
        for (r, signer_caps) in news.iter().zip(caps) {
            let at = self.nodes.len();
            self.nodes[parent].children.push(at);
            self.nodes.push(TreeNode {
                digest: r.digest,
                number: r.revision.number,
                parent: Some(parent),
                children: Vec::new(),
                state: state.clone(),
                signer_caps,
            });
            self.chain.push(at);
            parent = at;
        }
        let (number, digest) = (last.revision.number, last.digest);
        for b in &mut self.branches {
            if b.head_digest == before {
                (b.head_number, b.head_digest) = (number, digest);
            }
        }
        sort_branches(&mut self.branches);
        self.highest_found = self.highest_found.max(number);
    }
}

fn sort_branches(branches: &mut [Branch]) {
    branches.sort_by(|a, b| {
        b.head_number
            .cmp(&a.head_number)
            .then(a.head_digest.cmp(&b.head_digest))
    });
}

/// Verifies the history of a vault. `revisions` are all revision records
/// that were found and that decoded, keyed by digest.
pub fn verify(
    bootstrap: &Bootstrap,
    bootstrap_digest: Digest,
    revisions: &Revisions,
    selector: &BranchSelector,
) -> History {
    let root = TreeNode {
        digest: bootstrap_digest,
        number: 0,
        parent: None,
        children: Vec::new(),
        state: Arc::new(AuthorityState::initial(bootstrap)),
        signer_caps: 0,
    };
    verify_from(bootstrap, root, revisions, selector)
}

/// Verifies the history after `root`: the bootstrap, or the revision that a
/// snapshot describes.
pub fn verify_from(
    bootstrap: &Bootstrap,
    root: TreeNode,
    revisions: &Revisions,
    selector: &BranchSelector,
) -> History {
    let base = root.number;
    let mut by_predecessor: HashMap<Digest, Vec<&Arc<OpenedRevision>>> = HashMap::new();
    let mut highest_found = 0;
    for rev in revisions.values() {
        if rev.revision.vault_id != bootstrap.vault_id {
            continue;
        }
        highest_found = highest_found.max(rev.revision.number);
        by_predecessor
            .entry(rev.revision.predecessor)
            .or_default()
            .push(rev);
    }
    for list in by_predecessor.values_mut() {
        list.sort_by_key(|r| r.digest);
    }

    let mut nodes = vec![root];
    let mut rejected = Vec::new();
    let mut queue = vec![0usize];
    while let Some(index) = queue.pop() {
        let (digest, number) = (nodes[index].digest, nodes[index].number);
        let Some(candidates) = by_predecessor.get(&digest) else {
            continue;
        };
        for cand in candidates {
            let rev = &cand.revision;
            match child_state(bootstrap, &nodes[index].state, number, cand) {
                Ok((state, signer_caps)) => {
                    let child = nodes.len();
                    nodes.push(TreeNode {
                        digest: cand.digest,
                        number: rev.number,
                        parent: Some(index),
                        children: Vec::new(),
                        state,
                        signer_caps,
                    });
                    nodes[index].children.push(child);
                    queue.push(child);
                }
                Err(e) => rejected.push(Rejected {
                    number: rev.number,
                    digest: cand.digest,
                    kind: e.kind,
                    reason: e.message,
                }),
            }
        }
    }

    // Branch heads are the leaves below the bootstrap.
    let leaves: Vec<usize> = (1..nodes.len())
        .filter(|&i| nodes[i].children.is_empty())
        .collect();
    // Verification already refused continuations of signers without manage.
    let mut abandoned_digests = Vec::new();
    let mut uncounted = Vec::new();
    for node in nodes.iter().skip(1) {
        let Some(rev) = revisions.get(&node.digest) else {
            continue;
        };
        let Some(c) = &rev.revision.continuation else {
            continue;
        };
        let end = (c.abandoned_number, c.abandoned_digest);
        let named = leaves
            .iter()
            .find(|&&l| (nodes[l].number, nodes[l].digest) == end);
        let Some(&named) = named else { continue };
        let before = node.parent.unwrap_or(0);
        let device = (rev.revision.signer_device, rev.signer_key);
        let at = (node.number, rev.revision.created_at);
        if stands(&nodes, revisions, before, named, device, at) {
            abandoned_digests.push(end);
        } else {
            uncounted.push(node.digest);
        }
    }
    let mut branches: Vec<Branch> = leaves
        .iter()
        .map(|&i| Branch {
            head_number: nodes[i].number,
            head_digest: nodes[i].digest,
            fork_point: fork_point(&nodes, i),
            abandoned: abandoned_digests.contains(&(nodes[i].number, nodes[i].digest)),
        })
        .collect();
    sort_branches(&mut branches);

    let live: Vec<usize> = leaves
        .iter()
        .copied()
        .filter(|&i| !abandoned_digests.contains(&(nodes[i].number, nodes[i].digest)))
        .collect();
    let mut unresolved_fork = false;
    let mut branch_unknown = false;
    let selected = match (live.len(), selector) {
        (0, _) if leaves.is_empty() => None,
        (0, _) => {
            // Every branch is abandoned by another; nothing is left to follow.
            unresolved_fork = true;
            None
        }
        (_, BranchSelector::Digest(prefix)) => {
            let prefix = prefix.to_lowercase();
            let matching: Vec<usize> = live
                .iter()
                .copied()
                .filter(|&leaf| {
                    path(&nodes, leaf)
                        .iter()
                        .any(|&n| nodes[n].digest.hex().starts_with(&prefix))
                })
                .collect();
            if matching.len() == 1 && prefix.len() >= MIN_BRANCH_DIGITS {
                Some(matching[0])
            } else {
                unresolved_fork = live.len() > 1;
                branch_unknown = true;
                None
            }
        }
        (1, _) => Some(live[0]),
        _ => {
            unresolved_fork = true;
            None
        }
    };
    let mut chain = selected.map(|leaf| path(&nodes, leaf)).unwrap_or_default();
    if base > 0 && (selected.is_some() || leaves.is_empty()) {
        chain.insert(0, 0);
    }
    History {
        nodes,
        chain,
        branches,
        unresolved_fork,
        rejected,
        highest_found,
        branch_unknown,
        uncounted,
        base,
    }
}

fn path(nodes: &[TreeNode], leaf: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = Some(leaf);
    while let Some(n) = at {
        if n == 0 {
            break;
        }
        out.push(n);
        at = nodes[n].parent;
    }
    out.reverse();
    out
}

/// Whether a device that signs the revision after `tip`, `at` this number
/// and time, may give up the branch that ends with `head` (format section
/// 7, rule 4). It must hold manage in a grant that this branch also accepts:
/// one from before the fork that the branch did not revoke, or one that such
/// a device recorded after the fork. So a removed owner device cannot abandon
/// its removal, neither itself nor through a device that it adds before.
fn stands(
    nodes: &[TreeNode],
    revisions: &Revisions,
    tip: usize,
    head: usize,
    device: (Id, [u8; 32]),
    at: (u64, u64),
) -> bool {
    let other: HashSet<usize> = path(nodes, head).into_iter().collect();
    let ours = path(nodes, tip);
    let shared = ours.iter().take_while(|n| other.contains(n)).count();
    let fork = shared.checked_sub(1).map_or(&nodes[0], |i| &nodes[ours[i]]);
    let end = &nodes[head];
    let time = revisions
        .get(&end.digest)
        .map_or(0, |r| r.revision.created_at);
    let mut standing: HashSet<Id> = end
        .state
        .grants
        .iter()
        .filter(|(id, g)| fork.state.grants.contains_key(id) && g.valid(end.number + 1, time))
        .map(|(id, _)| *id)
        .collect();
    let holds = |standing: &HashSet<Id>, state: &AuthorityState, d: (Id, [u8; 32]), n, t| {
        state.grants.iter().any(|(id, g)| {
            standing.contains(id)
                && g.owns(d.0, &d.1)
                && state.vault_scope == Some(g.grant.scope_id)
                && g.valid(n, t)
        })
    };
    for &i in &ours[shared..] {
        let node = &nodes[i];
        let Some(rev) = revisions.get(&node.digest) else {
            return false;
        };
        let signer = (rev.revision.signer_device, rev.signer_key);
        let created = rev.revision.created_at;
        if holds(&standing, &node.state, signer, node.number, created) {
            let new = node.state.grants.iter();
            standing.extend(
                new.filter(|(_, g)| g.from_revision == node.number)
                    .map(|(id, _)| *id),
            );
        }
    }
    holds(&standing, &nodes[tip].state, device, at.0, at.1)
}

fn fork_point(nodes: &[TreeNode], leaf: usize) -> u64 {
    let mut at = nodes[leaf].parent;
    while let Some(n) = at {
        if nodes[n].children.len() > 1 || n == 0 {
            return nodes[n].number;
        }
        at = nodes[n].parent;
    }
    0
}

/// Checks one candidate revision on a verified parent and returns the
/// authority after it and the capabilities of its signer. The service uses
/// it to check a commit before it accepts the revision.
pub fn check_child(
    bootstrap: &Bootstrap,
    parent_state: &AuthorityState,
    parent_number: u64,
    cand: &OpenedRevision,
) -> Result<(AuthorityState, u64), ArchiveError> {
    let parent = Arc::new(parent_state.clone());
    let (state, caps) = child_state(bootstrap, &parent, parent_number, cand)?;
    drop(parent);
    Ok((Arc::unwrap_or_clone(state), caps))
}

/// [`check_child`] for a parent whose authority is shared: a revision that
/// changes nothing of it gets the same one.
fn child_state(
    bootstrap: &Bootstrap,
    parent_state: &Arc<AuthorityState>,
    parent_number: u64,
    cand: &OpenedRevision,
) -> Result<(Arc<AuthorityState>, u64), ArchiveError> {
    let rev = &cand.revision;
    if rev.number != parent_number + 1 {
        return Err(ArchiveError::invalid(format!(
            "revision {} names a predecessor of number {parent_number}",
            rev.number
        )));
    }
    if rev.number == 1 && rev.revision_id != bootstrap.first_revision_id {
        return Err(ArchiveError::invalid(
            "revision 1 is not the first revision that the bootstrap names",
        ));
    }
    let mut state = parent_state.clone();
    if rev.number == 1 {
        Arc::make_mut(&mut state).vault_scope = Some(rev.scope_id);
    }
    if Some(rev.scope_id) != state.vault_scope {
        return Err(ArchiveError::unsupported(format!(
            "revision {} is for a folder scope; this reader version reads only the vault scope",
            rev.number
        )));
    }
    if !rev.authority.is_empty() {
        Arc::make_mut(&mut state).apply(cand).map_err(|reason| {
            ArchiveError::invalid(format!("revision {}: {reason}", rev.number))
        })?;
    }
    if !state.recovery_pins.contains_key(&rev.recovery_epoch) {
        return Err(ArchiveError::invalid(format!(
            "revision {} names recovery epoch {}, which no signed record pins",
            rev.number, rev.recovery_epoch
        )));
    }
    let signer_caps = state.capabilities(
        rev.signer_device,
        &cand.signer_key,
        rev.number,
        rev.created_at,
    );
    if signer_caps == 0 {
        return Err(ArchiveError::invalid(format!(
            "revision {} is signed by device {} without a valid grant at that revision",
            rev.number, rev.signer_device
        )));
    }
    if !rev.authority.is_empty() && signer_caps & caps::MANAGE == 0 {
        return Err(ArchiveError::invalid(format!(
            "revision {} changes authority but its signer lacks the manage capability",
            rev.number
        )));
    }
    // Only an owner device starts an access epoch, and only the next one: the
    // keys of any other would reach nobody (format section 7, rule 3).
    if let Some(e) = parent_state.access_epoch.filter(|e| *e != rev.access_epoch) {
        if signer_caps & caps::MANAGE == 0 {
            return Err(ArchiveError::invalid(format!(
                "revision {} starts access epoch {} but its signer lacks the manage capability",
                rev.number, rev.access_epoch
            )));
        }
        if e.checked_add(1) != Some(rev.access_epoch) {
            return Err(ArchiveError::invalid(format!(
                "revision {} goes from access epoch {e} to {}, which is not the next one",
                rev.number, rev.access_epoch
            )));
        }
    }
    if state.access_epoch != Some(rev.access_epoch) {
        Arc::make_mut(&mut state).access_epoch = Some(rev.access_epoch);
    }
    // A reader takes the first catalog key that its keys open, so a false one
    // would close the catalog.
    if !rev.catalog_keys.is_empty() && signer_caps & caps::MANAGE == 0 {
        return Err(ArchiveError::invalid(format!(
            "revision {} carries catalog keys but its signer lacks the manage capability",
            rev.number
        )));
    }
    if rev
        .catalog_keys
        .iter()
        .any(|k| (k.scope_id, k.access_epoch) != (rev.scope_id, rev.access_epoch))
    {
        return Err(ArchiveError::invalid(format!(
            "revision {} carries the catalog key of another access epoch",
            rev.number
        )));
    }
    // Only an owner device resolves a fork (format section 6.3).
    if rev.continuation.is_some() && signer_caps & caps::MANAGE == 0 {
        return Err(ArchiveError::invalid(format!(
            "revision {} carries a continuation but its signer lacks the manage capability",
            rev.number
        )));
    }
    Ok((state, signer_caps))
}
