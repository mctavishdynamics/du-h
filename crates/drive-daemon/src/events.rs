//! Events of the daemon for a client that would otherwise ask again and
//! again (DaemonIpc). A connection that sends `subscribe` gets one line for
//! each change of the state or of the jobs, until either side ends. The first
//! lines hold everything, so a client that connects again has missed nothing.
//! An event says nothing that the same client could not ask for.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::daemon::Daemon;
use crate::paths::Paths;

/// The clients that may listen at once.
const MOST: usize = 16;
/// The least time between two looks: many changes together are one event.
const GAP: Duration = Duration::from_millis(200);
/// What rings no bell, such as a speed, is looked at this often.
const LOOK: Duration = Duration::from_secs(1);
/// A line comes at least this often, so that a client knows that the daemon
/// still runs.
const ALIVE: Duration = Duration::from_secs(15);
/// A client that takes nothing for so long is let go.
const STUCK: Duration = Duration::from_secs(10);

/// Rings when something changed.
#[derive(Default)]
pub struct Bell {
    rung: Mutex<u64>,
    wake: Condvar,
}

impl Bell {
    pub fn ring(&self) {
        *self.rung.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.wake.notify_all();
    }

    /// Waits for a ring after the one that was `seen`, at most this long.
    fn wait(&self, seen: &mut u64, most: Duration) {
        let rung = self.rung.lock().unwrap_or_else(|e| e.into_inner());
        let wait = self.wake.wait_timeout_while(rung, most, |n| n == seen);
        *seen = *wait.unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// The count of the changes of the journal, which rings with each.
pub struct Changes {
    pub count: u64,
    pub bell: Arc<Bell>,
}

impl std::ops::AddAssign<u64> for Changes {
    fn add_assign(&mut self, n: u64) {
        self.count += n;
        self.bell.ring();
    }
}

static LISTENING: AtomicUsize = AtomicUsize::new(0);

/// The place of one listener.
pub(crate) struct Place;

impl Place {
    pub fn take() -> Option<Self> {
        let free = |n| (n < MOST).then_some(n + 1);
        let (set, get) = (Ordering::SeqCst, Ordering::SeqCst);
        LISTENING.try_update(set, get, free).ok().map(|_| Place)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        LISTENING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether the other end closed. A listener sends nothing more.
fn closed(stream: &UnixStream) -> bool {
    let mut byte = 0u8;
    // SAFETY: recv writes at most one byte into `byte`.
    let n = unsafe {
        let at = (&mut byte as *mut u8).cast();
        let how = libc::MSG_PEEK | libc::MSG_DONTWAIT;
        libc::recv(stream.as_raw_fd(), at, 1, how)
    };
    n == 0
}

/// Sends the events until the client or the daemon goes. The request was
/// checked like every other one, and the place is given back at the end.
pub(crate) fn send(daemon: &Arc<Daemon>, mut stream: UnixStream, _place: Place) {
    if stream.set_write_timeout(Some(STUCK)).is_err() {
        return;
    }
    let bell = daemon.bell();
    let (mut rung, mut change) = (0, Value::Null);
    let (mut state, mut jobs) = (Value::Null, HashMap::<i64, Value>::new());
    let mut first = true;
    let mut said = Instant::now();
    while !daemon.is_leaving() && !closed(&stream) {
        let start = Instant::now();
        let mut events = Vec::new();
        if let Ok(now) = daemon.status() {
            if now != state {
                events.push(json!({ "event": "state", "state": now }));
                state = now;
            }
        }
        if let Ok(now) = daemon.jobs(&json!({ "since": change })) {
            if let Some(list) = now["jobs"].as_array() {
                let number = |j: &Value| j["job"].as_i64().unwrap_or(0);
                let there: HashMap<i64, Value> =
                    list.iter().map(|j| (number(j), j.clone())).collect();
                // In the order of the list.
                let new: Vec<&Value> = list
                    .iter()
                    .filter(|j| jobs.get(&number(j)) != Some(j))
                    .collect();
                let gone: Vec<i64> = jobs
                    .keys()
                    .filter(|id| !there.contains_key(id))
                    .copied()
                    .collect();
                if first || !new.is_empty() || !gone.is_empty() {
                    events.push(json!({ "event": "jobs", "jobs": new, "gone": gone }));
                }
                jobs = there;
            }
            change = now["change"].clone();
        }
        first = false;
        if events.is_empty() && said.elapsed() >= ALIVE {
            events.push(json!({ "event": "alive" }));
        }
        for e in &events {
            if writeln!(stream, "{e}").is_err() {
                return;
            }
            said = Instant::now();
        }
        // A long list is looked at less often.
        std::thread::sleep(GAP.max(start.elapsed() * 5));
        bell.wait(&mut rung, LOOK);
    }
}

/// The events as a client reads them.
pub struct Events(BufReader<UnixStream>);

impl Events {
    /// Listens to the daemon, with the token of this user.
    pub fn open(paths: &Paths) -> Result<Self, String> {
        let ask = json!({ "op": "subscribe" });
        let stream = crate::ipc::request(paths, ask).map_err(|r| r.text)?;
        let late = Some(ALIVE * 3);
        stream.set_read_timeout(late).map_err(|e| e.to_string())?;
        let mut events = Self(BufReader::new(stream));
        let answer = events.line()?;
        match answer["ok"] == true && answer["events"] == true {
            true => Ok(events),
            false => Err(answer["message"]
                .as_str()
                .or(answer["error"].as_str())
                .unwrap_or("the daemon sends no events")
                .into()),
        }
    }

    fn line(&mut self) -> Result<Value, String> {
        let mut line = String::new();
        match self.0.read_line(&mut line) {
            Ok(0) => Err("the daemon ended".into()),
            Ok(_) => serde_json::from_str(&line).map_err(|e| format!("the daemon answer: {e}")),
            Err(_) => Err(crate::ipc::SILENT.into()),
        }
    }
}

impl Iterator for Events {
    /// An error is the end.
    type Item = Result<Value, String>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.line() {
                Ok(e) if e["event"] == "alive" => {}
                other => return Some(other),
            }
        }
    }
}
