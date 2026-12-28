//! The fetcher of a server: a program beside the service that downloads a link
//! for a person. It gets public keys only, so that it can encrypt what comes
//! and open nothing that is stored, except a ZIP file of the vault that the
//! person lets it unzip. It has no database and no volume, and it
//! says of a download no more than bytes and one word when it fails.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use drive_archive::crypto::{Identity, Recipient};
use drive_protocol::fetch::{self, Look, Order, LOOK_BYTES, SEALED_BYTES};
use drive_protocol::{b64, FetchNews};
use serde_json::Value;

mod run;
mod stored;
pub mod unzip;
pub mod web;

use stored::Stored;
use web::{Reason, Web};

const LOOKS: usize = 4;
const AT_ONCE: usize = 3;
/// Downloads that wait or run.
const MOST: usize = 200;
/// How often the service hears of each download.
const NEWS: Duration = Duration::from_secs(5);
/// How long the service may be away, as in an update, before a download that
/// has something for it fails.
const AWAY: Duration = Duration::from_secs(15 * 60);

fn news_time() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("DRIVE_TEST_FETCH_NEWS_MS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    NEWS
}

/// Where the service has what belongs to a ticket.
fn source(service: &str, ticket: &str) -> String {
    format!("{service}{}/fetch-objects/{ticket}", drive_protocol::PREFIX)
}

fn whole(a: ureq::Response, most: usize) -> Result<Vec<u8>, Reason> {
    let mut out = Vec::new();
    let read = a.into_reader().take(most as u64 + 1).read_to_end(&mut out);
    match read {
        Ok(n) if n <= most => Ok(out),
        _ => Err("storedUnread"),
    }
}

/// One download, from the order to its end.
pub(crate) struct Job {
    /// Where the service takes what belongs to it.
    address: String,
    agent: ureq::Agent,
    order: Order,
    bytes: AtomicU64,
    running: AtomicBool,
    stop: AtomicBool,
    began: Instant,
}

impl Job {
    /// Gives the service something.
    fn tell(&self, method: &str, path: &str, body: &[u8]) -> Result<(), Reason> {
        self.ask(method, path, body, "storageFailed").map(|_| ())
    }

    /// Reads something of the ZIP file of the vault that it unzips.
    pub(crate) fn read(&self, what: &str, most: usize) -> Result<Vec<u8>, Reason> {
        let a = self.ask("GET", &format!("/source/{what}"), &[], "storedUnread")?;
        whole(a, most)
    }

    /// It tries again while the service is away.
    fn ask(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        failed: Reason,
    ) -> Result<ureq::Response, Reason> {
        let until = Instant::now() + AWAY;
        for attempt in 0u32.. {
            if self.stop.load(Ordering::Relaxed) {
                return Err("stopped");
            }
            let ask = self
                .agent
                .request(method, &format!("{}{path}", self.address));
            match ask.send_bytes(body) {
                Ok(a) => return Ok(a),
                // The download ended, by a cancel or in another way.
                Err(ureq::Error::Status(404 | 409 | 410, _)) => {
                    self.stop.store(true, Ordering::Relaxed);
                    return Err("stopped");
                }
                Err(ureq::Error::Status(408 | 429 | 500.., _) | ureq::Error::Transport(_))
                    if Instant::now() < until => {}
                Err(_) => return Err(failed),
            }
            std::thread::sleep(Duration::from_millis(250 << attempt.min(6)));
        }
        unreachable!("it ends with an answer")
    }

    fn news(&self, state: &str, reason: Option<&str>) -> Vec<u8> {
        let news = FetchNews {
            bytes: self.bytes.load(Ordering::Relaxed),
            state: state.into(),
            reason: reason.map(Into::into),
        };
        serde_json::to_vec(&news).expect("news serialize")
    }
}

pub struct Fetcher {
    service: String,
    key: Identity,
    web: Web,
    agent: ureq::Agent,
    looks: AtomicUsize,
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    waiting: Mutex<VecDeque<(String, Arc<Job>)>>,
    more: Condvar,
}

impl Fetcher {
    pub fn new(service: &str) -> Arc<Self> {
        Arc::new(Self {
            service: service.trim_end_matches('/').into(),
            key: Identity::generate(),
            web: Web::new(),
            agent: ureq::AgentBuilder::new()
                .try_proxy_from_env(false)
                .timeout_connect(Duration::from_secs(5))
                .timeout_read(Duration::from_secs(120))
                .timeout_write(Duration::from_secs(60))
                .build(),
            looks: AtomicUsize::new(0),
            jobs: Mutex::default(),
            waiting: Mutex::default(),
            more: Condvar::new(),
        })
    }

    /// Answers the service until the process ends.
    pub fn serve(self: Arc<Self>, listener: TcpListener) {
        for _ in 0..AT_ONCE {
            let me = self.clone();
            std::thread::spawn(move || loop {
                me.next();
            });
        }
        let me = self.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(news_time());
            me.say_news();
        });
        for conn in listener.incoming().flatten() {
            let me = self.clone();
            std::thread::spawn(move || {
                let _ = me.answer(conn);
            });
        }
    }

    /// Says of every download that it lives, and hears which are over.
    fn say_news(&self) {
        let all: Vec<_> = self.jobs.lock().expect("jobs").values().cloned().collect();
        for job in all {
            let running = job.running.load(Ordering::Relaxed);
            let news = job.news(if running { "fetching" } else { "waiting" }, None);
            let ask = self.agent.post(&format!("{}/news", job.address));
            if let Err(ureq::Error::Status(404, _)) = ask.send_bytes(&news) {
                job.stop.store(true, Ordering::Relaxed);
            }
        }
    }

    fn next(&self) {
        let (id, job) = {
            let mut waiting = self.waiting.lock().expect("waiting");
            loop {
                match waiting.pop_front() {
                    Some(j) => break j,
                    None => waiting = self.more.wait(waiting).expect("waiting"),
                }
            }
        };
        if !job.stop.load(Ordering::Relaxed) {
            job.running.store(true, Ordering::Relaxed);
            // A panic ends one download and not the thread that does the next.
            let work = std::panic::AssertUnwindSafe(|| run::carry(&self.web, &job));
            let done = std::panic::catch_unwind(work).unwrap_or(Err("stopped"));
            let news = match done {
                Ok(()) => job.news("fetched", None),
                Err(why) => job.news("failed", Some(why)),
            };
            let _ = job.tell("POST", "/news", &news);
        }
        self.jobs.lock().expect("jobs").remove(&id);
    }

    fn start(&self, ask: &Value) -> u16 {
        let text = |k: &str| ask[k].as_str().unwrap_or_default();
        let (id, ticket) = (text("id"), text("ticket"));
        let Ok(sealed) = b64::decode(text("order")) else {
            return 400;
        };
        // An order for the key of an earlier start.
        let Ok(order) = fetch::open::<Order>(&sealed, &[&self.key], SEALED_BYTES) else {
            return 412;
        };
        let mut jobs = self.jobs.lock().expect("jobs");
        if jobs.contains_key(id) {
            return 204;
        }
        if jobs.len() >= MOST {
            return 409;
        }
        let job = Arc::new(Job {
            address: source(&self.service, ticket),
            agent: self.agent.clone(),
            order,
            bytes: AtomicU64::new(0),
            running: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            began: Instant::now(),
        });
        jobs.insert(id.into(), job.clone());
        drop(jobs);
        self.waiting
            .lock()
            .expect("waiting")
            .push_back((id.into(), job));
        self.more.notify_one();
        204
    }

    /// The ticket, if there is one, opens the way to a ZIP file of the vault.
    fn look(&self, body: &[u8], ticket: &str) -> Result<Vec<u8>, u16> {
        let ask: Look = fetch::open(body, &[&self.key], LOOK_BYTES).map_err(|_| 412u16)?;
        let reply = Recipient::parse(&ask.reply).map_err(|_| 400u16)?;
        struct Place<'a>(&'a AtomicUsize);
        impl Drop for Place<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let before = self.looks.fetch_add(1, Ordering::SeqCst);
        let _place = Place(&self.looks);
        if before >= LOOKS {
            return Err(409);
        }
        let found = match &ask.stored {
            None => run::look(&self.web, &ask.url),
            Some(of) => run::look_stored(Stored::open(of, |what, most| {
                let address = source(&self.service, ticket);
                let a = self.agent.get(&format!("{address}/source/{what}")).call();
                whole(a.map_err(|_| "storedUnread")?, most)
            })),
        };
        Ok(fetch::seal(&found, &reply))
    }

    fn answer(&self, mut conn: TcpStream) -> std::io::Result<()> {
        conn.set_read_timeout(Some(Duration::from_secs(30)))?;
        conn.set_write_timeout(Some(Duration::from_secs(60)))?;
        let mut from = BufReader::new(conn.try_clone()?);
        let (first, length) = head(&mut from)?;
        let mut words = first.split(' ');
        let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let mut say = |status: u16, body: &[u8]| {
            write!(
                conn,
                "HTTP/1.1 {status} -\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )?;
            conn.write_all(body)
        };
        // In base64, with some words around it.
        if length > SEALED_BYTES * 3 / 2 {
            return say(413, b"");
        }
        let mut body = vec![0; length];
        from.read_exact(&mut body)?;
        match (method, path) {
            ("GET", "/key") => say(200, self.key.recipient().text().as_bytes()),
            ("POST", p) if p.split('/').nth(1) == Some("look") => {
                match self.look(&body, p.split('/').nth(2).unwrap_or("")) {
                    Ok(found) => say(200, &found),
                    Err(status) => say(status, b""),
                }
            }
            ("POST", "/start") => {
                let ask = serde_json::from_slice(&body).unwrap_or(Value::Null);
                say(self.start(&ask), b"")
            }
            ("DELETE", id) => {
                let job = self
                    .jobs
                    .lock()
                    .expect("jobs")
                    .get(id.trim_matches('/'))
                    .cloned();
                if let Some(j) = job {
                    j.stop.store(true, Ordering::Relaxed);
                }
                say(204, b"")
            }
            _ => say(404, b""),
        }
    }
}

/// The first line of a request and the length of its body.
fn head(from: &mut impl BufRead) -> std::io::Result<(String, usize)> {
    let mut first = String::new();
    from.take(16 << 10).read_line(&mut first)?;
    let mut length = 0;
    for _ in 0..100 {
        let mut l = String::new();
        from.take(16 << 10).read_line(&mut l)?;
        if l.trim_end().is_empty() {
            return Ok((first.trim_end().into(), length));
        }
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().map_err(std::io::Error::other)?;
            }
        }
    }
    Err(std::io::Error::other("the head is too long"))
}

/// Runs the fetcher until the process ends.
pub fn run(service: &str, listen: &str) -> Result<(), String> {
    #[cfg(unix)]
    // SAFETY: plain system calls. The memory of this process holds what people
    // download: it goes into no core dump, and no other program looks into it.
    unsafe {
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        libc::setrlimit(libc::RLIMIT_CORE, &none);
        #[cfg(target_os = "linux")]
        libc::prctl(libc::PR_SET_DUMPABLE, 0);
    }
    let listener = TcpListener::bind(listen).map_err(|e| format!("{listen}: {e}"))?;
    println!("The fetcher listens on {listen}. It keeps nothing.");
    Fetcher::new(service).serve(listener);
    Ok(())
}
