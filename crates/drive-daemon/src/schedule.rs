//! How the jobs of the daemon share the line (TransferScheduling): limits
//! on both directions, a share for interactive work, segment slots that
//! jobs get in turn, and fewer slots while the service is overloaded.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use drive_remote::http::Meter;
use serde::{Deserialize, Serialize};

/// The memory for segments in transfer.
const BUFFER_BUDGET: usize = 256 << 20;
/// Most segments in transfer at once: each holds its plaintext and its
/// sealed bytes.
pub const MAX_WORKERS: usize = BUFFER_BUDGET / (2 * drive_archive::crypto::MAX_SEGMENT_PLAINTEXT);
/// Most jobs that move at once.
pub const MAX_JOBS: usize = 3;
/// The slowest limit: below it a segment takes too long to be useful.
pub const SLOWEST: u64 = 32 << 10;
/// The share of bulk transfers while interactive work is active.
const BULK_SHARE: f64 = 0.8;
/// How long after its last byte interactive work counts as active.
const INTERACTIVE: Duration = Duration::from_secs(2);
/// With a limit, one segment should move within this time, so that pausing
/// and resuming lose little.
const SEGMENT_SECONDS: u64 = 20;
/// Segments without trouble before one more moves at once.
const GROW_AFTER: u32 = 8;

/// What the user set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Limits {
    /// Bytes per second; none is no limit.
    pub upload: Option<u64>,
    pub download: Option<u64>,
    /// Segments in transfer at once.
    pub workers: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            upload: None,
            download: None,
            workers: MAX_WORKERS,
        }
    }
}

/// When the next byte of one direction may move.
#[derive(Default)]
struct Pace {
    all: Option<Instant>,
    bulk: Option<Instant>,
    interactive: Option<Instant>,
}

impl Pace {
    /// Books `bytes` and returns the time at which they may move. Idle time
    /// earns nothing, so the limit also holds after a pause.
    fn book(&mut self, now: Instant, rate: u64, bytes: usize, bulk: bool) -> Instant {
        let after = |t: Option<Instant>| t.map_or(now, |t| t.max(now));
        let time = Duration::from_secs_f64(bytes as f64 / rate as f64);
        let mut start = after(self.all);
        if bulk {
            start = start.max(after(self.bulk));
            let busy = self
                .interactive
                .is_some_and(|t| now.duration_since(t) < INTERACTIVE);
            self.bulk = Some(start + if busy { time.div_f64(BULK_SHARE) } else { time });
        } else {
            self.interactive = Some(now);
        }
        self.all = Some(after(self.all) + time);
        start
    }
}

struct Slots {
    /// Segments that move now, by job, and jobs that wait for a slot.
    active: HashMap<i64, usize>,
    waiting: HashMap<i64, usize>,
    /// Shrinks when the service is overloaded and grows again slowly.
    open: usize,
    good: u32,
}

/// The line that every transfer of the daemon shares.
pub struct Line {
    limits: Mutex<Limits>,
    up: Mutex<Pace>,
    down: Mutex<Pace>,
    slots: (Mutex<Slots>, Condvar),
}

impl Line {
    pub fn new(limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            slots: (
                Mutex::new(Slots {
                    active: HashMap::new(),
                    waiting: HashMap::new(),
                    open: limits.workers,
                    good: 0,
                }),
                Condvar::new(),
            ),
            limits: Mutex::new(limits),
            up: Mutex::default(),
            down: Mutex::default(),
        })
    }

    pub fn limits(&self) -> Limits {
        *self.limits.lock().expect("limits")
    }

    pub fn set_limits(&self, limits: Limits) {
        *self.limits.lock().expect("limits") = limits;
        self.slots.0.lock().expect("slots").open = limits.workers;
        self.slots.1.notify_all();
    }

    /// Waits until the bytes may move; false when `stopped` came first.
    fn pass(&self, up: bool, bytes: usize, bulk: bool, stopped: &dyn Fn() -> bool) -> bool {
        let limits = self.limits();
        let (rate, pace) = if up {
            (limits.upload, &self.up)
        } else {
            (limits.download, &self.down)
        };
        if let Some(rate) = rate {
            let at = pace
                .lock()
                .expect("pace")
                .book(Instant::now(), rate.max(1), bytes, bulk);
            loop {
                let left = at.saturating_duration_since(Instant::now());
                if left.is_zero() || stopped() {
                    break;
                }
                std::thread::sleep(left.min(Duration::from_millis(50)));
            }
        }
        !stopped()
    }

    /// A slot to move one segment. Jobs that wait get slots in turn: a job
    /// never takes one while another waits with fewer.
    pub fn slot<'a>(
        self: &'a Arc<Self>,
        job: i64,
        up: bool,
        segment: u64,
        stopped: &dyn Fn() -> bool,
    ) -> Option<Slot<'a>> {
        let (lock, turn) = &self.slots;
        let mut s = lock.lock().expect("slots");
        *s.waiting.entry(job).or_default() += 1;
        let got = loop {
            if stopped() {
                break false;
            }
            let limits = self.limits();
            let by_rate = if up { limits.upload } else { limits.download }
                .map_or(usize::MAX, |r| {
                    (r * SEGMENT_SECONDS / segment.max(1)) as usize
                });
            let mine = s.active.get(&job).copied().unwrap_or(0);
            let all: usize = s.active.values().sum();
            let fair = s
                .waiting
                .keys()
                .all(|j| *j == job || s.active.get(j).copied().unwrap_or(0) >= mine);
            if all < s.open.min(by_rate).max(1) && fair {
                break true;
            }
            s = turn
                .wait_timeout(s, Duration::from_millis(100))
                .expect("slots")
                .0;
        };
        let left = s.waiting.get_mut(&job).expect("a waiting job");
        *left -= 1;
        if *left == 0 {
            s.waiting.remove(&job);
        }
        if got {
            *s.active.entry(job).or_default() += 1;
        }
        drop(s);
        turn.notify_all();
        got.then_some(Slot { line: self, job })
    }

    fn answered(&self, status: Option<u16>) {
        let mut s = self.slots.0.lock().expect("slots");
        match status {
            Some(429 | 503) => {
                s.open = (s.open / 2).max(1);
                s.good = 0;
            }
            Some(200..=299) => {
                s.good += 1;
                if s.good >= GROW_AFTER && s.open < self.limits().workers {
                    s.open += 1;
                    s.good = 0;
                }
            }
            _ => {}
        }
    }
}

pub struct Slot<'a> {
    line: &'a Line,
    job: i64,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut s = self.line.slots.0.lock().expect("slots");
        if let Some(n) = s.active.get_mut(&self.job) {
            *n -= 1;
            if *n == 0 {
                s.active.remove(&self.job);
            }
        }
        drop(s);
        self.line.slots.1.notify_all();
    }
}

/// The meter of one running job.
pub struct JobMeter {
    line: Arc<Line>,
    stop: AtomicBool,
    /// Stopped to let a job with a higher priority go first.
    pub yielded: AtomicBool,
    /// The bytes of the last seconds.
    recent: Mutex<VecDeque<(Instant, u64)>>,
}

const WINDOW: Duration = Duration::from_secs(5);

impl JobMeter {
    pub fn new(line: Arc<Line>) -> Arc<Self> {
        Arc::new(Self {
            line,
            stop: AtomicBool::new(false),
            yielded: AtomicBool::new(false),
            recent: Mutex::default(),
        })
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Bytes per second over the last seconds.
    pub fn speed(&self) -> u64 {
        let now = Instant::now();
        let mut r = self.recent.lock().expect("recent");
        while r.front().is_some_and(|(t, _)| now - *t > WINDOW) {
            r.pop_front();
        }
        let Some((first, _)) = r.front() else {
            return 0;
        };
        let time = (now - *first).as_secs_f64().max(1.);
        (r.iter().map(|(_, n)| n).sum::<u64>() as f64 / time) as u64
    }
}

impl Meter for JobMeter {
    fn pass(&self, up: bool, bytes: usize) -> bool {
        if !self.line.pass(up, bytes, true, &|| self.stopped()) {
            return false;
        }
        let now = Instant::now();
        let mut r = self.recent.lock().expect("recent");
        match r.back_mut() {
            // Close pieces count as one, so the list stays short.
            Some((t, n)) if now - *t < Duration::from_millis(100) => *n += bytes as u64,
            _ => r.push_back((now, bytes as u64)),
        }
        true
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn answered(&self, status: Option<u16>) {
        self.line.answered(status);
    }
}

/// The meter of interactive work: catalog reads, previews and playback. It
/// ends when the device locks.
pub struct Interactive {
    pub line: Arc<Line>,
    pub stop: Arc<AtomicBool>,
}

impl Meter for Interactive {
    fn pass(&self, up: bool, bytes: usize) -> bool {
        self.line.pass(up, bytes, false, &|| self.stopped())
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
    fn answered(&self, _: Option<u16>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many bytes per second each side books when both always ask.
    fn share(bulk: bool, interactive: bool) -> (f64, f64) {
        let mut p = Pace::default();
        let start = Instant::now();
        let end = start + Duration::from_secs(10);
        let (mut b, mut i) = (0, 0);
        let (mut next_b, mut next_i) = (start, start);
        while next_b.min(next_i) < end {
            if bulk && (next_b <= next_i || !interactive) {
                next_b = p.book(next_b, 1_000_000, 10_000, true);
                b += 10_000;
            } else {
                next_i = p.book(next_i, 1_000_000, 10_000, false);
                i += 10_000;
            }
            if !bulk {
                next_b = end;
            }
            if !interactive {
                next_i = end;
            }
        }
        (b as f64 / 10., i as f64 / 10.)
    }

    #[test]
    fn the_limit_holds_and_interactive_work_keeps_a_share() {
        let (b, _) = share(true, false);
        assert!((950_000. ..1_050_000.).contains(&b), "bulk alone: {b}");
        let (b, i) = share(true, true);
        assert!(b + i < 1_050_000., "together: {b} + {i}");
        assert!(i >= 190_000., "the interactive share: {i}");
        assert!(b >= 190_000., "bulk is not starved: {b}");
    }

    #[test]
    fn slots_go_around_and_shrink_under_load() {
        let line = Line::new(Limits {
            workers: 4,
            ..Limits::default()
        });
        let go = || false;
        let held: Vec<_> = (0..4)
            .map(|_| line.slot(1, true, 1, &go).unwrap())
            .collect();
        // Job 2 waits; the next free slot is its own, not job 1's.
        std::thread::scope(|s| {
            let second = s.spawn(|| line.slot(2, true, 1, &go).is_some());
            while line.slots.0.lock().unwrap().waiting.is_empty() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let asked = Instant::now();
            assert!(line
                .slot(1, true, 1, &|| asked.elapsed() > Duration::from_millis(300))
                .is_none());
            drop(held);
            assert!(second.join().unwrap());
        });
        line.answered(Some(503));
        assert_eq!(line.slots.0.lock().unwrap().open, 2);
        for _ in 0..GROW_AFTER {
            line.answered(Some(200));
        }
        assert_eq!(line.slots.0.lock().unwrap().open, 3);
    }

    #[test]
    fn a_limit_keeps_segments_short() {
        let line = Line::new(Limits {
            upload: Some(1 << 20),
            ..Limits::default()
        });
        let go = || false;
        // 32 MiB at 1 MiB/s: one segment at a time.
        let first = line.slot(1, true, 32 << 20, &go).unwrap();
        let asked = Instant::now();
        let more = line.slot(1, true, 32 << 20, &|| {
            asked.elapsed() > Duration::from_millis(200)
        });
        assert!(more.is_none());
        drop(first);
    }
}
