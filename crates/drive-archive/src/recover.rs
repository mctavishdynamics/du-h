//! Opening a vault for recovery: the kit, the sources, history and the
//! catalog, with every finding that a reader reports. It has no platform
//! input or output, so that the standalone reader and the browser reader
//! report the same findings for the same objects.

use crate::archive::Archive;
use crate::catalog::{Catalog, KeyRing};
use crate::freshness::{freshness, CheckpointProblem};
use crate::history::{BranchSelector, History};
use crate::kit::Kit;
use crate::source::Source;
use crate::ErrorKind;

/// A finding other than complete, in the order of precedence of the reader
/// outcomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Finding {
    /// The options name a branch or a revision that the vault does not have.
    Usage,
    WrongKey,
    InsufficientAccess,
    UnsupportedFormat,
    MissingObjects,
    MissingRevision,
    DamagedCiphertext,
    ConflictingHistories,
}

/// The finding of an error of a given kind.
pub fn finding_of(kind: ErrorKind) -> Finding {
    match kind {
        ErrorKind::WrongKey => Finding::WrongKey,
        ErrorKind::Access => Finding::InsufficientAccess,
        ErrorKind::Unsupported => Finding::UnsupportedFormat,
        ErrorKind::Missing => Finding::MissingObjects,
        ErrorKind::Authentication | ErrorKind::Malformed => Finding::DamagedCiphertext,
        ErrorKind::Invalid => Finding::ConflictingHistories,
        // The grants say so, with a history that verifies.
        ErrorKind::Removed => Finding::InsufficientAccess,
    }
}

/// Findings with their reasons, each once.
#[derive(Clone, Debug, Default)]
pub struct Findings {
    pub items: Vec<(Finding, String)>,
}

impl Findings {
    pub fn add(&mut self, finding: Finding, reason: impl Into<String>) {
        let reason = reason.into();
        if !self
            .items
            .iter()
            .any(|(f, r)| *f == finding && *r == reason)
        {
            self.items.push((finding, reason));
        }
    }
}

/// What to open.
#[derive(Clone, Debug, Default)]
pub struct Options<'a> {
    /// The digest prefix of a revision on the branch to follow at a fork.
    pub branch: Option<String>,
    /// The catalog at this revision instead of the head.
    pub revision: Option<u64>,
    /// Start at the snapshot of this revision, for a history with a gap.
    pub from_snapshot: Option<u64>,
    /// A saved head checkpoint.
    pub checkpoint: Option<&'a [u8]>,
}

/// A vault opened as far as the sources allow.
pub struct Opened {
    pub kit: Kit,
    pub archive: Archive,
    pub history: History,
    pub catalog: Catalog,
    pub keyring: KeyRing,
    pub freshness: String,
    pub findings: Findings,
    /// Every snapshot, verified against the replay.
    pub snapshots: Vec<crate::snapshot::SnapshotReport>,
}

/// The usable snapshot of revision `number` (format section 17.1).
fn snapshot_start(
    archive: &Archive,
    history: &History,
    keyring: &KeyRing,
    number: u64,
) -> Result<crate::snapshot::Start, Findings> {
    let fail = |finding, reason: String| {
        let mut f = Findings::default();
        f.add(finding, reason);
        Err(f)
    };
    let head = history.head_number();
    if number <= head {
        return fail(
            Finding::Usage,
            format!("the history verifies to revision {head}, so no snapshot is needed; --revision {number} shows that state"),
        );
    }
    let mut found: Option<crate::snapshot::Start> = None;
    let mut refused = archive
        .damaged_snapshots
        .contains(&number)
        .then(|| "the record is damaged".to_string());
    let mut snapshots: Vec<_> = archive.snapshots.iter().collect();
    snapshots.sort_by_key(|s| s.digest);
    for s in snapshots
        .into_iter()
        .filter(|s| s.snapshot.number == number)
    {
        match crate::snapshot::start(archive, history, keyring, s) {
            Err(e) => refused = Some(e),
            Ok(s) => match &found {
                Some(f)
                    if f.node.digest != s.node.digest || f.catalog.image() != s.catalog.image() =>
                {
                    return fail(
                        Finding::ConflictingHistories,
                        format!("owner devices signed different snapshots of revision {number}"),
                    )
                }
                Some(_) => {}
                None => found = Some(s),
            },
        }
    }
    match (found, refused) {
        (Some(s), _) => Ok(s),
        (None, Some(e)) => fail(
            Finding::DamagedCiphertext,
            format!("the snapshot of revision {number} cannot be used: {e}"),
        ),
        (None, None) => fail(
            Finding::Usage,
            format!("no source holds a snapshot of revision {number}"),
        ),
    }
}

/// Opens a vault with a kit. A failure that leaves nothing to read returns
/// its findings as the error.
pub fn open(kit: Kit, sources: Vec<Box<dyn Source>>, opts: &Options) -> Result<Opened, Findings> {
    let mut findings = Findings::default();
    let archive = match Archive::load_with_kit(sources, &kit) {
        Ok(a) => a,
        Err(f) => {
            let mut outs = Findings::default();
            for p in &f.problems {
                if p.kind == ErrorKind::Unsupported {
                    outs.add(
                        Finding::UnsupportedFormat,
                        format!("{}: {}", p.key, p.message),
                    );
                }
            }
            outs.add(finding_of(f.error.kind), f.error.message);
            return Err(outs);
        }
    };
    let pinned = archive.bootstrap.recovery_recipient.clone();
    if let Some(e) = &archive.bootstrap_lost {
        let finding = match finding_of(e.kind) {
            // A bootstrap that the kit refuses is a damaged object here.
            Finding::WrongKey => Finding::DamagedCiphertext,
            f => f,
        };
        findings.add(finding, e.message.clone());
    }
    for p in &archive.problems {
        if p.kind == ErrorKind::Unsupported {
            findings.add(
                Finding::UnsupportedFormat,
                format!("{} in {}: {}", p.key, p.source, p.message),
            );
        }
        if p.kind == ErrorKind::Access {
            findings.add(
                Finding::InsufficientAccess,
                format!("{}: {}", p.source, p.message),
            );
        }
        if p.lost {
            findings.add(
                Finding::DamagedCiphertext,
                format!(
                    "record {} is damaged in {} and no source holds a good copy: {}",
                    p.key, p.source, p.message
                ),
            );
        }
    }

    let selector = match &opts.branch {
        Some(prefix) => BranchSelector::Digest(prefix.clone()),
        None => BranchSelector::None,
    };
    let mut keyring = KeyRing::default();
    keyring
        .recovery
        .push((kit.recovery_epoch, kit.recovery_identity.clone_identity()));
    let mut history = archive.history(&selector);
    let mut start = None;
    if let Some(n) = opts.from_snapshot {
        let plain = archive.history(&BranchSelector::None);
        if plain.unresolved_fork {
            findings.add(
                Finding::Usage,
                "the history forks, and a snapshot does not resolve a fork; select a branch without --from-snapshot",
            );
            return Err(findings);
        }
        let s = snapshot_start(&archive, &plain, &keyring, n)?;
        history = archive.history_from(&s, &selector);
        start = Some(s);
        findings.add(
            Finding::MissingRevision,
            format!("restored from the snapshot of revision {n}; history incomplete"),
        );
    } else if !history.unresolved_fork && !history.branch_unknown {
        for n in crate::snapshot::above_head(&archive, &history) {
            if snapshot_start(&archive, &history, &keyring, n).is_ok() {
                findings.add(
                    Finding::MissingRevision,
                    format!(
                        "the history verifies only to revision {}, and an owner device signed a snapshot of revision {n}; add --from-snapshot {n} to start there",
                        history.head_number()
                    ),
                );
            }
        }
    }

    // The kit must open its recovery epoch: its recipient is the one that
    // the history pins for that epoch. At a fork, what the branches share
    // decides, so that a foreign kit is called that before the fork is judged.
    let state = history.settled_state();
    let kit_recipient = kit.recovery_identity.recipient().text();
    let epoch_pin = state.recovery_pins.get(&kit.recovery_epoch).cloned().or(
        if kit.recovery_epoch == archive.bootstrap.recovery_epoch {
            Some(pinned)
        } else {
            None
        },
    );
    if epoch_pin.as_deref() != Some(kit_recipient.as_str()) {
        findings.add(
            Finding::WrongKey,
            format!(
                "the kit does not open recovery epoch {} of this vault",
                kit.recovery_epoch
            ),
        );
        return Err(findings);
    }

    if history.branch_unknown {
        let heads: Vec<String> = history
            .branches
            .iter()
            .filter(|b| !b.abandoned)
            .map(|b| format!("revision {} ({})", b.head_number, b.head_digest.hex()))
            .collect();
        findings.add(
            Finding::Usage,
            format!(
                "--branch {} does not name one branch; give at least {} digits of the digest of one of the heads: {}",
                opts.branch.as_deref().unwrap_or(""),
                crate::history::MIN_BRANCH_DIGITS,
                heads.join(", ")
            ),
        );
    }
    if history.unresolved_fork {
        let branches: Vec<String> = history
            .branches
            .iter()
            .filter(|b| !b.abandoned)
            .map(|b| {
                format!(
                    "revision {} ({}) from revision {}",
                    b.head_number,
                    b.head_digest.short(),
                    b.fork_point
                )
            })
            .collect();
        findings.add(
            Finding::ConflictingHistories,
            format!(
                "the history forks into {}; select one with --branch <digest prefix>",
                branches.join(" and ")
            ),
        );
    }
    if history.chain.is_empty() && !history.unresolved_fork && !history.branch_unknown {
        findings.add(
            Finding::MissingRevision,
            "no revision after the bootstrap verifies",
        );
    }
    if history.has_gap() {
        findings.add(
            Finding::MissingRevision,
            format!(
                "records name revision {}, but the history verifies only to revision {}",
                history.highest_found,
                history
                    .branches
                    .iter()
                    .map(|b| b.head_number)
                    .max()
                    .unwrap_or(history.base)
            ),
        );
    }
    for r in &history.rejected {
        let o = match r.kind {
            ErrorKind::Unsupported => Finding::UnsupportedFormat,
            _ => Finding::DamagedCiphertext,
        };
        // A rejected record matters only when no valid record replaces it.
        let replaced = history.nodes.iter().any(|n| n.number == r.number);
        if !replaced {
            findings.add(
                o,
                format!(
                    "revision {} ({}) does not verify: {}",
                    r.number,
                    r.digest.short(),
                    r.reason
                ),
            );
        }
    }

    if opts.revision.is_some_and(|r| r < history.base) {
        findings.add(
            Finding::Usage,
            format!(
                "the snapshot starts at revision {}; --revision cannot go before it",
                history.base
            ),
        );
        return Err(findings);
    }
    if let Some(upto) = opts.revision {
        // Never another state than the one that the owner asked for.
        let head = history.head_number();
        if upto > head && head > 0 {
            let known = opts
                .checkpoint
                .and_then(|c| crate::model::Checkpoint::open(c).ok())
                .filter(|c| c.checkpoint.vault_id == archive.bootstrap.vault_id)
                .map_or(0, |c| c.checkpoint.number)
                .max(history.highest_found);
            findings.add(
                if known >= upto {
                    Finding::MissingRevision
                } else {
                    Finding::Usage
                },
                format!(
                    "revision {upto} is not in the verified history; the highest available revision is {head}"
                ),
            );
            return Err(findings);
        }
    }
    let (catalog, stop) = match &start {
        Some(s) => archive.catalog_from(s, &history, &keyring, opts.revision),
        None => archive.catalog(&history, &keyring, opts.revision),
    };
    if let Some(stop) = stop {
        let o = match stop.error.kind {
            ErrorKind::WrongKey => Finding::WrongKey,
            ErrorKind::Unsupported => Finding::UnsupportedFormat,
            ErrorKind::Invalid => Finding::MissingRevision,
            _ => Finding::DamagedCiphertext,
        };
        findings.add(
            o,
            format!(
                "history stops before revision {}: {}",
                stop.revision, stop.error.message
            ),
        );
    }

    let snapshots = crate::snapshot::verify_all(&archive, &history, &keyring);
    let f = freshness(&archive, &history, opts.checkpoint);
    for (problem, reason) in f.problems {
        findings.add(
            match problem {
                CheckpointProblem::Damaged => Finding::DamagedCiphertext,
                CheckpointProblem::Conflict => Finding::ConflictingHistories,
                CheckpointProblem::Behind => Finding::MissingRevision,
            },
            reason,
        );
    }
    Ok(Opened {
        kit,
        archive,
        history,
        catalog,
        keyring,
        freshness: f.text,
        findings,
        snapshots,
    })
}
