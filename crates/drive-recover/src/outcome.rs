//! The distinct outcomes of the reader and its summary.

use std::fmt;

/// An outcome other than complete. The order is the order of precedence:
/// when several apply, the exit code is the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Outcome {
    Usage = 2,
    WrongKey = 10,
    InsufficientAccess = 11,
    UnsupportedFormat = 12,
    MissingObjects = 20,
    MissingRevision = 21,
    DamagedCiphertext = 22,
    ConflictingHistories = 23,
    IncompleteRestore = 30,
    DestinationProblem = 31,
}

impl Outcome {
    pub fn code(self) -> i32 {
        self as i32
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::WrongKey => "wrong key",
            Self::InsufficientAccess => "insufficient access",
            Self::UnsupportedFormat => "unsupported format",
            Self::MissingObjects => "missing objects",
            Self::MissingRevision => "missing revision",
            Self::DamagedCiphertext => "damaged ciphertext",
            Self::ConflictingHistories => "conflicting histories",
            Self::IncompleteRestore => "incomplete restore",
            Self::DestinationProblem => "destination problem",
        }
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Collected outcomes with their reasons.
#[derive(Default, Debug)]
pub struct Outcomes {
    pub items: Vec<(Outcome, String)>,
}

impl Outcomes {
    pub fn add(&mut self, outcome: Outcome, reason: impl Into<String>) {
        let reason = reason.into();
        if !self
            .items
            .iter()
            .any(|(o, r)| *o == outcome && *r == reason)
        {
            self.items.push((outcome, reason));
        }
    }

    pub fn has(&self, outcome: Outcome) -> bool {
        self.items.iter().any(|(o, _)| *o == outcome)
    }

    /// The exit code: 0 when complete, else the first applicable outcome.
    pub fn exit_code(&self) -> i32 {
        self.items
            .iter()
            .map(|(o, _)| *o)
            .min()
            .map_or(0, Outcome::code)
    }

    /// The outcomes in the order of precedence.
    pub fn sorted(&self) -> Vec<(Outcome, String)> {
        let mut items = self.items.clone();
        items.sort_by_key(|(o, _)| *o);
        items
    }

    pub fn print(&self) {
        if self.items.is_empty() {
            println!("outcome: complete");
            return;
        }
        let items = self.sorted();
        let first = items[0].0;
        println!("outcome: {first} (exit code {})", first.code());
        for (o, reason) in &items {
            println!("  - {o}: {}", crate::shown(reason));
        }
    }
}
