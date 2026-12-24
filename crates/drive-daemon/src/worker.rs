//! What a headless worker does with the orders of an owner device, and what
//! it reports. An order counts when a device that may manage the vault signed
//! it and its number is above that of the last one, which this computer
//! keeps. A service that holds an order back, or gives an old one, thus
//! leaves the worker with the order that it has.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_client::media::Recipe;
use drive_protocol::worker::{Mode, Order, Report, KINDS};
use drive_remote::workers::{kind_of, order_for, order_shown, send_order, send_report, shown};
use serde_json::{json, Value};

use crate::daemon::{free_bytes, Daemon};

/// How often a worker asks for its order.
const ASK_EVERY: Duration = Duration::from_secs(10);
/// How often it reports while nothing changes.
const REPORT_EVERY: Duration = Duration::from_secs(60);
const NOTE: &str = "worker order";

/// What every decoder of this process may use; zero is no limit.
static CORES: AtomicU64 = AtomicU64::new(0);
static MEMORY: AtomicU64 = AtomicU64::new(0);
static DISK: AtomicU64 = AtomicU64::new(0);

pub(crate) fn cores() -> Option<u64> {
    Some(CORES.load(Ordering::Relaxed)).filter(|n| *n > 0)
}
pub(crate) fn memory() -> Option<u64> {
    Some(MEMORY.load(Ordering::Relaxed)).filter(|n| *n > 0)
}
pub(crate) fn disk() -> Option<u64> {
    Some(DISK.load(Ordering::Relaxed)).filter(|n| *n > 0)
}

#[derive(Default)]
pub(crate) struct Ward {
    /// The last order was read from this disk.
    loaded: bool,
    number: u64,
    order: Order,
    /// The service answered for the first time; before, no job is taken.
    asked: bool,
    asked_at: Option<Instant>,
    reported_at: Option<Instant>,
    reported: String,
    doing: Option<&'static str>,
    since: u64,
    done: [u64; 3],
    failed: [u64; 3],
}

impl Ward {
    fn state(&self) -> &'static str {
        match (self.doing, self.order.mode) {
            (Some(_), _) => "working",
            (None, Mode::Pause) => "paused",
            (None, Mode::Drain) => "drained",
            (None, Mode::Run) if !self.order.limits.is_time(local_time().0) => "off-hours",
            (None, Mode::Run) => "idle",
        }
    }
}

impl Daemon {
    /// Reads the last order from the disk, once.
    fn ward(&self) -> std::sync::MutexGuard<'_, Ward> {
        let mut w = self.ward.lock().expect("ward");
        if !w.loaded {
            w.loaded = true;
            w.since = drive_client::system_clock();
            let kept = self.note(NOTE);
            let order = kept["order"]
                .as_str()
                .and_then(|o| Order::decode(&hex::decode(o).ok()?).ok());
            if let Some(o) = order {
                w.number = kept["number"].as_u64().unwrap_or(0);
                w.order = o;
                in_force(&w.order);
            }
        }
        w
    }

    /// Whether this worker may begin a job now. Another client than a
    /// headless one has no orders.
    pub(crate) fn may_begin(&self) -> bool {
        if !self.worker.load(Ordering::Relaxed) {
            return true;
        }
        let w = self.ward();
        w.asked && w.order.mode == Mode::Run && w.order.limits.is_time(local_time().0)
    }

    pub(crate) fn may_do(&self, r: Recipe) -> bool {
        !self.worker.load(Ordering::Relaxed) || self.ward().order.limits.allows(kind_of(r))
    }

    /// Whether the job in hand has to stop.
    pub(crate) fn is_paused(&self) -> bool {
        self.worker.load(Ordering::Relaxed) && self.ward().order.mode == Mode::Pause
    }

    /// Counts a job: at its begin without a result.
    pub(crate) fn count_job(&self, r: Recipe, result: Option<bool>) {
        if !self.worker.load(Ordering::Relaxed) {
            return;
        }
        let kind = kind_of(r);
        let i = KINDS.iter().position(|k| *k == kind).expect("a kind");
        let mut w = self.ward();
        w.doing = result.is_none().then_some(kind);
        match result {
            Some(true) => w.done[i] += 1,
            Some(false) => w.failed[i] += 1,
            None => {}
        }
    }

    /// The job in hand was given back.
    pub(crate) fn uncount_job(&self) {
        self.ward().doing = None;
    }

    /// Asks for the order and reports, beside the work, when that is due.
    pub(crate) fn worker_due(self: &Arc<Self>) {
        if !self.worker.load(Ordering::Relaxed) || !self.has_session() {
            return;
        }
        let every = crate::hook!("DRIVE_TEST_ORDERS_MS")
            .and_then(|v| v.parse().ok())
            .map_or(ASK_EVERY, Duration::from_millis);
        if self.ward().asked_at.is_none_or(|t| t.elapsed() >= every) {
            self.beside("orders", |me| {
                if let Err(e) = me.ask_for_order() {
                    if !me.is_locked() {
                        eprintln!("worker: orders: {e}");
                    }
                }
                me.ward().asked_at = Some(Instant::now());
            });
        }
    }

    fn ask_for_order(&self) -> Result<(), String> {
        let remote = self.device_remote()?;
        let s = self.last()?;
        let me = s.state.device();
        let notes = remote.workers(s.state.vault()).map_err(|e| e.message)?;
        let order = notes
            .into_iter()
            .find(|w| w.device_id == me.hex())
            .and_then(|w| w.order);
        if let Some(n) = order {
            // Its signer may be an owner that this device has not seen yet.
            let read =
                order_for(&s, me, &n).or_else(|_| self.fresh().and_then(|s| order_for(&s, me, &n)));
            match read {
                Ok((number, order)) if number > self.ward().number => {
                    self.set_note(
                        NOTE,
                        &json!({ "number": number, "order": hex::encode(order.encode()) }),
                    )?;
                    eprintln!("worker: the order is now {}", order_shown(number, &order));
                    in_force(&order);
                    let mut w = self.ward();
                    (w.number, w.order) = (number, order);
                }
                Ok(_) => {}
                Err(e) => eprintln!("worker: an order does not count: {}", e.message),
            }
        }
        let report = {
            let mut w = self.ward();
            if !w.asked {
                w.asked = true;
                self.wake();
            }
            let state = w.state();
            let now = format!(
                "{} {state} {:?} {:?} {:?}",
                w.number, w.doing, w.done, w.failed
            );
            let due = w.reported != now || w.reported_at.is_none_or(|t| t.elapsed() > REPORT_EVERY);
            if !due {
                return Ok(());
            }
            w.reported = now;
            w.reported_at = Some(Instant::now());
            Report {
                order: w.number,
                state: state.into(),
                doing: w.doing.unwrap_or("").into(),
                since: w.since,
                done: w.done,
                failed: w.failed,
                ..Report::default()
            }
        };
        let report = self.with_machine(report);
        send_report(&s, &remote, &report).map_err(|e| {
            self.ward().reported.clear();
            e.message
        })
    }

    fn with_machine(&self, mut r: Report) -> Report {
        let state = &self.paths.state;
        r.cache_bytes =
            bytes_in(&crate::media::scratch_root(state)) + bytes_in(&state.join("index"));
        r.free_bytes = free_bytes(state).unwrap_or(0);
        r.cores = std::thread::available_parallelism().map_or(1, |n| n.get() as u64);
        let load = fs::read_to_string("/proc/loadavg").unwrap_or_default();
        let load: f64 = load
            .split(' ')
            .next()
            .and_then(|l| l.parse().ok())
            .unwrap_or(0.0);
        r.load = (load * 100.0 / r.cores as f64) as u64;
        for line in fs::read_to_string("/proc/meminfo")
            .unwrap_or_default()
            .lines()
        {
            let mut words = line.split_whitespace();
            let (name, kib) = (
                words.next(),
                words.next().and_then(|n| n.parse::<u64>().ok()),
            );
            match (name, kib) {
                (Some("MemTotal:"), Some(n)) => r.memory = n << 10,
                (Some("MemAvailable:"), Some(n)) => r.memory_free = n << 10,
                _ => {}
            }
        }
        r.encoder = crate::hardware::known().unwrap_or("").into();
        let offset = local_time().1;
        r.offset = if offset < 0 {
            1440 + offset.unsigned_abs()
        } else {
            offset as u64
        };
        r
    }

    /// On an owner device: changes the order of a worker.
    pub fn order_worker(&self, device: &str, change: &Value) -> Result<Value, String> {
        let device = drive_archive::Id::parse_hex(device).map_err(|e| e.message)?;
        self.owner_session(|s, remote| {
            let (n, o) = send_order(s, remote, device, change).map_err(|e| e.message)?;
            Ok(json!({ "device": device.hex(), "order": order_shown(n, &o) }))
        })
    }

    /// What the workers of the vault do, by device.
    pub(crate) fn workers_shown(
        s: &drive_client::Session,
        remote: &drive_remote::RemoteStore,
    ) -> Value {
        remote
            .workers(s.state.vault())
            .map(|w| shown(s, &w))
            .unwrap_or_default()
    }
}

/// Makes the limits of an order those of the decoders.
fn in_force(o: &Order) {
    CORES.store(o.limits.cores, Ordering::Relaxed);
    MEMORY.store(o.limits.memory_mib << 20, Ordering::Relaxed);
    DISK.store(o.limits.disk_mib << 20, Ordering::Relaxed);
}

fn bytes_in(dir: &Path) -> u64 {
    let mut n = 0;
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        match e.metadata() {
            Ok(m) if m.is_dir() => n += bytes_in(&e.path()),
            Ok(m) => n += m.len(),
            Err(_) => {}
        }
    }
    n
}

/// The minute of the day here, and the minutes that this clock is ahead of
/// UTC.
fn local_time() -> (u64, i64) {
    if let Some(m) = crate::hook!("DRIVE_TEST_MINUTE").and_then(|m| m.parse().ok()) {
        return (m, 0);
    }
    // SAFETY: localtime_r writes into `tm` and keeps no pointer.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    (
        (tm.tm_hour * 60 + tm.tm_min) as u64,
        i64::from(tm.tm_gmtoff as i32 / 60),
    )
}
