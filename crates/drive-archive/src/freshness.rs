//! Freshness: what a reader may claim about the head it found. Without a
//! checkpoint it claims only the latest visible verified revision; a
//! checkpoint whose witness cosignatures meet the policy makes it current.

use crate::archive::Archive;
use crate::history::History;
use crate::kit;
use crate::model::{caps, Checkpoint};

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
    pub problem: Option<(CheckpointProblem, String)>,
}

impl Freshness {
    fn plain(text: String) -> Self {
        Self {
            text,
            problem: None,
        }
    }

    fn problem(text: String, problem: CheckpointProblem, reason: String) -> Self {
        Self {
            text,
            problem: Some((problem, reason)),
        }
    }
}

/// Checks a saved head checkpoint against the verified history.
pub fn freshness(archive: &Archive, history: &History, checkpoint: Option<&[u8]>) -> Freshness {
    let head = history.head_number();
    let basic = format!(
        "latest visible verified revision {head} in the given sources; freshness unverified"
    );
    let Some(bytes) = checkpoint else {
        return Freshness::plain(basic);
    };
    let opened = match Checkpoint::open(bytes) {
        Ok(c) => c,
        Err(e) => {
            return Freshness::problem(
                basic,
                CheckpointProblem::Damaged,
                format!("the checkpoint does not verify: {e}"),
            );
        }
    };
    let c = &opened.checkpoint;
    if c.vault_id != archive.bootstrap.vault_id {
        return Freshness::problem(
            basic,
            CheckpointProblem::Conflict,
            "the checkpoint names another vault".into(),
        );
    }
    // The checkpoint signer must be an owner device of this history.
    let state = history
        .head()
        .map(|h| &h.state)
        .unwrap_or(&history.nodes[0].state);
    let signer_ok = state.grants.values().any(|g| {
        g.grant.device_id == c.signer_device
            && g.grant.device_signing_key == opened.signer_key
            && g.grant.capabilities & caps::MANAGE != 0
    });
    if !signer_ok {
        return Freshness::problem(
            basic,
            CheckpointProblem::Damaged,
            "the checkpoint is not signed by an owner device of this vault".into(),
        );
    }
    if c.number > head {
        return Freshness::problem(basic, CheckpointProblem::Behind, format!(
                "a checkpoint signed at {} shows revision {}, but the sources hold only revision {head}: they lag or replay an old head",
                kit::format_time(c.time),
                c.number
            ));
    }
    if c.number < history.base {
        return Freshness::plain(basic);
    }
    let on_chain = history
        .chain
        .iter()
        .map(|&i| &history.nodes[i])
        .find(|n| n.number == c.number);
    if on_chain.map(|n| n.digest) != Some(c.digest) {
        return Freshness::problem(
            basic,
            CheckpointProblem::Conflict,
            format!(
                "the checkpoint names another revision {} than the verified history",
                c.number
            ),
        );
    }
    let witnesses = &state.witness_keys;
    let k = opened
        .cosigners
        .iter()
        .filter(|key| witnesses.contains(key))
        .count() as u64;
    let n = witnesses.len() as u64;
    Freshness::plain(match state.witness_policy {
        Some((_, t)) if k >= t && t > 0 => format!(
            "verified current as of revision {}, cosigned by {k} of {n} at {}{}",
            c.number,
            kit::format_time(c.time),
            if head > c.number { format!("; revision {head} is newer and verified") } else { String::new() }
        ),
        _ => format!(
            "checkpoint of revision {} at {} has {k} of {n} witness cosignatures; freshness unverified; {basic}",
            c.number,
            kit::format_time(c.time)
        ),
    })
}
