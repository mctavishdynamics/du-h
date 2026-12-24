//! What the desktop session is told when no window may be open: that a
//! transfer needs the person, and that long work is done. One batch is the
//! work from the first job that moves until none is left; each kind of
//! notice comes at most once in it.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use zbus::{Connection, Proxy, Variant};
use zruntime::block_on;

use crate::daemon::Daemon;

/// Shorter work ends while the person still looks.
const LONG: Duration = Duration::from_secs(60);

const SERVICE: &str = "org.freedesktop.Notifications";
const OBJECT: &str = "/org/freedesktop/Notifications";

#[derive(Default)]
pub(crate) struct Batch {
    since: Option<Instant>,
    done: u64,
    blocked: Vec<i64>,
    failed: Vec<i64>,
    said: HashSet<&'static str>,
}

/// The connection to the session, made with the first notice, and the
/// notices that a click can answer.
#[derive(Default)]
pub(crate) struct Notices {
    bus: Mutex<Option<Connection>>,
    ours: Arc<Mutex<HashSet<u32>>>,
    /// What is still to be said, in its order, and the turn to say it: the
    /// first notice makes the connection and must not be overtaken.
    line: Mutex<VecDeque<(String, String)>>,
    turn: Mutex<()>,
}

fn long() -> Duration {
    crate::hook!("DRIVE_TEST_BATCH_MS")
        .and_then(|v| v.parse().ok())
        .map_or(LONG, Duration::from_millis)
}

impl Daemon {
    /// Takes down how a job came to rest.
    pub(crate) fn note_end(&self, job: i64) {
        let Ok(j) = self.find_job(job) else { return };
        let mut b = self.batch.lock().expect("batch");
        match j.state.as_str() {
            "blocked" => b.blocked.push(job),
            "failed" => b.failed.push(job),
            "complete" => b.done += 1,
            _ => {}
        }
    }

    /// Tells what there is to tell; the scheduler calls it on each turn.
    pub(crate) fn announce(self: &Arc<Self>) {
        const STILL: &[&str] = &[
            "queued",
            "preparing",
            "transferring",
            "publishing",
            "reconciling",
            "waitingForNetwork",
            "locked",
            "paused",
        ];
        // A job that came to rest is noted a moment after its state shows it,
        // and still belongs to this batch.
        let active = self.in_states(STILL) || self.has_running();
        let refused = self.refused.lock().expect("refused").is_some();
        let mut notices = Vec::new();
        {
            let mut b = self.batch.lock().expect("batch");
            if active && b.since.is_none() {
                b.since = Some(Instant::now());
            }
            if active && refused && b.said.insert("session") {
                notices.push((
                    "Sign in again".to_string(),
                    "The account session ended. The transfers go on after a sign-in.".to_string(),
                ));
            }
            for (kind, one, many) in [
                (
                    "blocked",
                    "A transfer needs you",
                    "transfers need a decision",
                ),
                ("failed", "A transfer failed", "transfers failed"),
            ] {
                let jobs = std::mem::take(if kind == "blocked" {
                    &mut b.blocked
                } else {
                    &mut b.failed
                });
                if !jobs.is_empty() && b.said.insert(kind) {
                    notices.push(match jobs[..] {
                        [job] => (one.to_string(), self.what(job)),
                        _ => (format!("{} {many}", jobs.len()), OPEN.to_string()),
                    });
                }
            }
            if !active {
                let took = b.since.map(|s| s.elapsed());
                if b.done > 0 && took.is_some_and(|t| t >= long()) {
                    notices.push(match b.done {
                        1 => ("A transfer is complete".into(), String::new()),
                        n => (format!("{n} transfers are complete"), String::new()),
                    });
                }
                *b = Batch::default();
            }
        }
        if !notices.is_empty() {
            let me = self.clone();
            me.notices.line.lock().expect("notices").extend(notices);
            // A session that does not answer holds up nothing.
            std::thread::spawn(move || {
                let _turn = me.notices.turn.lock().expect("notices");
                let next = || me.notices.line.lock().expect("notices").pop_front();
                while let Some((title, text)) = next() {
                    if let Err(e) = me.notices.send(&title, &text) {
                        eprintln!("the desktop was not told: {title}: {e}");
                    }
                }
            });
        }
    }

    /// The file of a job and what it waits for. Nothing of it is said while
    /// the device is locked.
    fn what(&self, job: i64) -> String {
        let named = self.find_job(job).and_then(|j| {
            let meta = self.meta(&j).map_err(|_| crate::held::LOCKED)?;
            Ok(format!("{}: {}", meta.name, meta.unveil(&j.reason)))
        });
        named.unwrap_or_else(|_| OPEN.into())
    }
}

const OPEN: &str = "Open the transfers to see them.";

impl Notices {
    fn send(&self, title: &str, text: &str) -> zbus::Result<()> {
        let bus = {
            let mut bus = self.bus.lock().expect("bus");
            match &*bus {
                Some(b) => b.clone(),
                None => {
                    let b = block_on(Connection::session())?;
                    let (listen, ours) = (b.clone(), self.ours.clone());
                    std::thread::spawn(move || block_on(clicks(&listen, &ours)));
                    bus.insert(b).clone()
                }
            }
        };
        // The text can hold a file name: it is no markup.
        let text = text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let hints = std::collections::HashMap::from([("desktop-entry", Variant::from("drive"))]);
        let sent = block_on(async {
            let p = Proxy::new(&bus, SERVICE, OBJECT, SERVICE).await?;
            p.call::<_, _, u32>(
                "Notify",
                &(
                    "Drive",
                    0u32,
                    "drive",
                    title,
                    text.as_str(),
                    &["default", "Show the transfers"][..],
                    hints,
                    -1i32,
                ),
            )
            .await
        });
        match sent {
            Ok(id) => {
                self.ours.lock().expect("notices").insert(id);
                Ok(())
            }
            Err(e) => {
                // The next notice looks for the session anew.
                *self.bus.lock().expect("bus") = None;
                Err(e)
            }
        }
    }
}

/// Opens the transfers when the person clicks a notice, until the session
/// ends.
async fn clicks(bus: &Connection, ours: &Mutex<HashSet<u32>>) {
    let Ok(proxy) = Proxy::new(bus, SERVICE, OBJECT, SERVICE).await else {
        return;
    };
    let Ok(mut signals) = proxy.receive_signal("ActionInvoked").await else {
        return;
    };
    while let Some(signal) = signals.next().await {
        let Ok((id, _)) = signal.body().deserialize::<(u32, String)>() else {
            continue;
        };
        if ours.lock().expect("notices").remove(&id) {
            show_transfers();
        }
    }
}

/// Starts the window at its transfers.
fn show_transfers() {
    let beside = std::env::current_exe()
        .ok()
        .map(|p| p.with_file_name("drive-desktop"))
        .filter(|p| p.exists());
    let window = beside.unwrap_or_else(|| PathBuf::from("drive-desktop"));
    let screen = ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some());
    let mut start = if screen {
        Command::new(window)
    } else {
        // The daemon started before the screen: the user manager knows it.
        let mut c = Command::new("systemd-run");
        c.args(["--user", "--collect", "--quiet"]).arg(window);
        c
    };
    start
        .args(["--page", "transfers"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match start.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => eprintln!("the window did not open: {e}"),
    }
}
