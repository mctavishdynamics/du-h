//! Which answers of the daemon may still change the window. A request
//! carries a ticket; a lock makes every ticket before it void, and an older
//! reading never replaces a newer one of the same thing.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long the window keeps what it shows while the daemon is silent.
const PATIENCE: Duration = Duration::from_secs(5);

/// What a request reads, where a later reading replaces an earlier one.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Reading {
    Status,
    Vault,
    Folder,
    Folders,
    Search,
    Index,
    Coverage,
    Access,
    Trash,
    Devices,
    /// Who has access to a shared folder.
    People,
    Pairings,
    Plans,
    Recovery,
    Deployment,
    Account,
    /// How far the data export is.
    Export,
    Held,
    History,
    Refresh,
    Service,
    Limit,
    Uploading,
    /// The restore and the import of an old vault.
    Old,
}

#[derive(Clone, Copy, Debug)]
pub struct Ticket {
    epoch: u64,
    number: u64,
    reading: Option<Reading>,
}

#[derive(Default)]
pub struct Requests {
    epoch: u64,
    count: u64,
    shown: HashMap<Reading, u64>,
}

impl Requests {
    pub fn ticket(&mut self, reading: Option<Reading>) -> Ticket {
        self.count += 1;
        Ticket { epoch: self.epoch, number: self.count, reading }
    }

    /// Whether the answer counts; a reading that counts is then the newest.
    pub fn accept(&mut self, t: Ticket) -> bool {
        if t.epoch != self.epoch {
            return false;
        }
        let Some(reading) = t.reading else { return true };
        let last = self.shown.entry(reading).or_default();
        if t.number < *last {
            return false;
        }
        *last = t.number;
        true
    }

    /// From now on no answer to an earlier request counts.
    pub fn forget(&mut self) {
        self.epoch += 1;
        self.shown.clear();
    }
}

/// Whether the daemon answers. A short silence, as when it starts again,
/// keeps the page and what the person was doing.
#[derive(Default)]
pub struct Link {
    since: Option<Instant>,
    /// It runs and does not answer in time, which no waiting repairs.
    hangs: bool,
}

impl Link {
    pub fn answered(&mut self) {
        *self = Self::default();
    }

    /// Notes a call that ran out of time. A new start after it has the
    /// whole patience again.
    pub fn hung(&mut self, now: Instant) {
        *self = Self { since: Some(now), hangs: true };
    }

    pub fn hangs(&self) -> bool {
        self.hangs
    }

    /// Notes a failed call; true once the silence is too long.
    pub fn failed(&mut self, now: Instant) -> bool {
        self.hangs = false;
        now.duration_since(*self.since.get_or_insert(now)) >= PATIENCE
    }

    pub fn is_silent(&self) -> bool {
        self.since.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_that_was_asked_before_a_lock_counts_after_it() {
        let mut r = Requests::default();
        let (reading, change) = (r.ticket(Some(Reading::Folder)), r.ticket(None));
        r.forget();
        assert!(!r.accept(reading) && !r.accept(change));
        let after = r.ticket(Some(Reading::Folder));
        assert!(r.accept(after));
    }

    #[test]
    fn an_older_reading_does_not_replace_a_newer_one() {
        let mut r = Requests::default();
        let (first, second) = (r.ticket(Some(Reading::Folder)), r.ticket(Some(Reading::Folder)));
        let other = r.ticket(Some(Reading::Trash));
        assert!(r.accept(second));
        assert!(!r.accept(first));
        assert!(r.accept(other));
    }

    #[test]
    fn a_short_silence_keeps_the_page() {
        let (mut l, start) = (Link::default(), Instant::now());
        assert!(!l.failed(start));
        assert!(l.is_silent());
        assert!(!l.failed(start + Duration::from_secs(4)));
        l.answered();
        assert!(!l.is_silent());
        assert!(!l.failed(start + Duration::from_secs(9)));
        assert!(l.failed(start + Duration::from_secs(14)));
    }
}
