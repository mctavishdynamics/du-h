//! Freshness: what a reader may claim about the head it found. Without a
//! checkpoint it claims only the latest visible verified revision; a
//! checkpoint whose witness cosignatures meet the policy makes it current.

use crate::archive::Archive;
use crate::history::History;
use crate::kit;
use crate::model::{caps, Checkpoint, OpenedCheckpoint};

/// Why a checkpoint does not support the head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckpointProblem {
    /// The checkpoint does not verify or is not signed by an owner device.
    Damaged,
    /// The checkpoint names another vault or another revision at its number.
    Conflict,
    /// The checkpoint shows a newer revision than the sources hold: they lag
    /// or replay an old head.
    Behind,
}

/// The freshness statement, and the problem of the checkpoint if any.
#[derive(Clone, Debug)]
pub struct Freshness {
    pub text: String,
    pub problems: Vec<(CheckpointProblem, String)>,
}

/// Checks the checkpoint that the owner gave, and those that the sources
/// hold, against the verified history (format section 11). One in the sources
/// that proves nothing is ignored: whoever can write there can add it.
pub fn freshness(archive: &Archive, history: &History, checkpoint: Option<&[u8]>) -> Freshness {
    let head = history.head_number();
    let mut out = Freshness {
        text: format!(
            "latest visible verified revision {head} in the given sources; freshness unverified"
        ),
        problems: Vec::new(),
    };
    // The revision of the newest checkpoint with enough witnesses.
    let mut current = 0;
    if let Some(bytes) = checkpoint {
        match Checkpoint::open(bytes) {
            Err(e) => out.problems.push((
                CheckpointProblem::Damaged,
                format!("the checkpoint does not verify: {e}"),
            )),
            Ok(c) => match judge(archive, history, &c) {
                Err(problem) => out.problems.push(problem),
                Ok(Some((text, enough))) => {
                    out.text = text;
                    current = if enough { c.checkpoint.number } else { 0 };
                }
                Ok(None) => {}
            },
        }
    }
    for c in &archive.checkpoints {
        match judge(archive, history, c) {
            Err((CheckpointProblem::Damaged, _)) => {}
            Err((problem, reason)) => {
                let problem = (problem, format!("in the sources: {reason}"));
                if !out.problems.contains(&problem) {
                    out.problems.push(problem);
                }
            }
            Ok(Some((text, true))) if c.checkpoint.number > current => {
                current = c.checkpoint.number;
                out.text = text;
            }
            Ok(_) => {}
        }
    }
    out
}

/// What one checkpoint says of the head, and whether enough witnesses
/// cosigned it; `None` when there is nothing to compare it with.
fn judge(
    archive: &Archive,
    history: &History,
    opened: &OpenedCheckpoint,
) -> Result<Option<(String, bool)>, (CheckpointProblem, String)> {
    let c = &opened.checkpoint;
    if c.vault_id != archive.bootstrap.vault_id {
        return Err((
            CheckpointProblem::Conflict,
            "the checkpoint names another vault".into(),
        ));
    }
    let behind = |head: u64| {
        let reason = format!(
            "a checkpoint signed at {} shows revision {}, but the sources hold only revision {head}: they lag or replay an old head",
            kit::format_time(c.time),
            c.number
        );
        Err((CheckpointProblem::Behind, reason))
    };
    let Some(head) = history.head() else {
        // Without a selected history the checkpoint can still show a gap.
        let highest = history.nodes.iter().map(|n| n.number).max().unwrap_or(0);
        return if c.number > highest {
            behind(highest)
        } else {
            Ok(None)
        };
    };
    // The signer was an owner device at the revision that the checkpoint
    // names. The head answers for a revision above it.
    let then = if c.number <= history.base {
        history.nodes.first()
    } else {
        history.at(c.number.min(head.number))
    };
    let bits = then.map_or(0, |n| {
        n.state
            .capabilities(c.signer_device, &opened.signer_key, c.number, c.time)
    });
    if bits & caps::MANAGE == 0 {
        return Err((
            CheckpointProblem::Damaged,
            "the checkpoint is not signed by an owner device of this vault".into(),
        ));
    }
    if c.number > head.number {
        return behind(head.number);
    }
    if c.number < history.base {
        return Ok(None);
    }
    if history.at(c.number).map(|n| n.digest) != Some(c.digest) {
        return Err((
            CheckpointProblem::Conflict,
            format!(
                "the checkpoint names another revision {} than the verified history",
                c.number
            ),
        ));
    }
    let witnesses = &head.state.witness_keys;
    let k = opened
        .cosigners
        .iter()
        .filter(|key| witnesses.contains(key))
        .count() as u64;
    let n = witnesses.len() as u64;
    let time = kit::format_time(c.time);
    Ok(Some(match head.state.witness_policy {
        Some((_, t)) if k >= t && t > 0 => {
            let newer = if head.number > c.number {
                format!("; revision {} is newer and verified", head.number)
            } else {
                String::new()
            };
            let text = format!(
                "verified current as of revision {}, cosigned by {k} of {n} at {time}{newer}",
                c.number
            );
            (text, true)
        }
        _ => (
            format!(
                "checkpoint of revision {} at {time} has {k} of {n} witness cosignatures; freshness unverified; latest visible verified revision {} in the given sources; freshness unverified",
                c.number, head.number
            ),
            false,
        ),
    }))
}
