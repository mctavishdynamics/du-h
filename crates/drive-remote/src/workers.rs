//! Orders to headless workers and their reports, on both sides: an owner
//! device writes an order and reads what a worker says; the worker finds the
//! order that holds for it. Every note is checked against the verified
//! history here, since the service only relays it. What the service can do is
//! to hold a note back, and then a worker keeps to the order that it has.

use drive_archive::model::caps;
use drive_archive::{ArchiveError, Id};
use drive_client::{Result, Session};
use drive_protocol as wire;
use drive_protocol::worker::{Kind, Limits, Mode, Note, Order, Report, INDEX, KINDS};
use serde_json::{json, Value};

use crate::{Failure, RemoteStore};

impl RemoteStore {
    pub fn workers_path(vault: Id) -> String {
        Self::path(&format!("/vaults/{vault}/workers"))
    }

    /// The notes of all workers. An older service has none.
    pub fn workers(&self, vault: Id) -> Result<Vec<wire::Worker>> {
        let path = Self::workers_path(vault);
        match self.retrying(|| self.send::<wire::Workers>("GET", &path, &[])) {
            Ok(w) => Ok(w.workers),
            Err(e) => match e.into_error() {
                e if e.kind == drive_archive::ErrorKind::Missing => Ok(Vec::new()),
                e => Err(e),
            },
        }
    }

    fn put_note(&self, vault: Id, worker: Id, kind: &str, note: wire::SignedNote) -> Result<()> {
        let body = serde_json::to_vec(&note).map_err(|e| ArchiveError::malformed(e.to_string()))?;
        let path = Self::path(&format!("/vaults/{vault}/workers/{worker}/{kind}"));
        self.exchange("PUT", &path, &body, 1 << 16)
            .map(|_| ())
            .map_err(Failure::into_error)
    }

    /// Gives a job back that this device did not do: it is offered again and
    /// the try does not count.
    pub fn release_lease(&self, job: &str, epoch: u64) -> Result<wire::JobInfo> {
        let body = serde_json::to_vec(&wire::LeaseRef { epoch })
            .map_err(|e| ArchiveError::malformed(e.to_string()))?;
        self.send("POST", &Self::path(&format!("/jobs/{job}/release")), &body)
            .map_err(Failure::into_error)
    }
}

/// The content of a note that is signed by `need` holders of the verified
/// history, for this vault and worker.
fn open(s: &Session, worker: Id, kind: Kind, n: &wire::SignedNote) -> Result<(Note, Vec<u8>)> {
    let note = Note::decode(&n.note)?;
    if note.vault != s.state.vault() || note.worker != worker {
        return Err(ArchiveError::invalid("the note is for another worker"));
    }
    let head = s
        .history
        .head()
        .ok_or_else(|| ArchiveError::invalid("no history"))?;
    let key = head
        .state
        .device_key(note.signer)
        .ok_or_else(|| ArchiveError::invalid("the note is of an unknown device"))?;
    let held = head
        .state
        .capabilities(note.signer, &key, head.number, (s.clock)());
    let right = match kind {
        Kind::Order => held & caps::MANAGE != 0,
        Kind::Report => held & caps::DERIVE != 0 && note.signer == worker,
    };
    if !right {
        return Err(ArchiveError::invalid(
            "the note is of a device without the right to it",
        ));
    }
    Note::verify(kind, &n.note, &n.signature, &key)?;
    let content = note.open(&s.scope_identities())?;
    Ok((note, content))
}

/// The order for `worker`, with its number, when an owner device of the
/// verified history signed it.
pub fn order_for(s: &Session, worker: Id, n: &wire::SignedNote) -> Result<(u64, Order)> {
    let (note, content) = open(s, worker, Kind::Order, n)?;
    Ok((note.number, Order::decode(&content)?))
}

/// A headless worker derives and never contributes. A desktop client does the
/// work for its own uploads and has no orders.
fn is_worker(s: &Session, device: Id) -> bool {
    s.history.head().is_some_and(|head| {
        head.state.device_key(device).is_some_and(|key| {
            let held = head
                .state
                .capabilities(device, &key, head.number, (s.clock)());
            held & caps::DERIVE != 0 && held & (caps::CONTRIBUTE | caps::MANAGE) == 0
        })
    })
}

/// Changes the order of a worker. What `change` leaves out stays as the last
/// order says: `mode`, `kinds`, `cores`, `memoryMiB`, `diskMiB`, and `hours`
/// as `22:00-06:00` or `always`.
pub fn send_order(
    s: &Session,
    remote: &RemoteStore,
    worker: Id,
    change: &Value,
) -> Result<(u64, Order)> {
    let vault = s.state.vault();
    if !is_worker(s, worker) {
        return Err(ArchiveError::invalid(
            "that device is no headless worker, so it takes no orders",
        ));
    }
    let known = remote.workers(vault)?;
    let last = known
        .iter()
        .find(|w| w.device_id == worker.hex())
        .and_then(|w| w.order.as_ref())
        .and_then(|o| order_for(s, worker, o).ok());
    let (number, mut order) = last.unwrap_or_default();
    amend(&mut order, change)?;
    // The clock, so that a service that hides the last order does not make
    // this one an old one for the worker.
    let number = (number + 1).max((s.clock)() * 1000);
    let (note, signature) = Note::write(
        Kind::Order,
        (vault, worker, s.state.device()),
        number,
        &order.encode(),
        &s.keys.device,
        &s.keys.scope_access.recipient(),
    )?;
    remote.put_note(vault, worker, "order", wire::SignedNote { note, signature })?;
    Ok((number, order))
}

/// Sends the report of this device.
pub fn send_report(s: &Session, remote: &RemoteStore, report: &Report) -> Result<()> {
    let (vault, me) = (s.state.vault(), s.state.device());
    let (note, signature) = Note::write(
        Kind::Report,
        (vault, me, me),
        (s.clock)(),
        &report.encode(),
        &s.keys.device,
        &s.keys.scope_access.recipient(),
    )?;
    remote.put_note(vault, me, "report", wire::SignedNote { note, signature })
}

fn amend(order: &mut Order, change: &Value) -> Result<()> {
    let no = |what: &str| ArchiveError::invalid(what);
    if let Some(m) = change["mode"].as_str() {
        order.mode = Mode::parse(m).ok_or_else(|| no("the mode is run, pause or drain"))?;
    }
    let l = &mut order.limits;
    if let Some(kinds) = change["kinds"].as_array() {
        l.kinds = kinds
            .iter()
            .filter_map(|k| k.as_str().map(str::to_string))
            .collect();
        l.kinds.sort();
        l.kinds.dedup();
        if l.kinds.len() == KINDS.len() {
            l.kinds.clear();
        }
    }
    for (name, field) in [
        ("cores", &mut l.cores),
        ("memoryMiB", &mut l.memory_mib),
        ("diskMiB", &mut l.disk_mib),
    ] {
        match &change[name] {
            Value::Null => {}
            v => {
                *field = v
                    .as_u64()
                    .ok_or_else(|| no("a limit is a whole number, or 0 for none"))?
            }
        }
    }
    if let Some(hours) = change["hours"].as_str() {
        (l.from, l.to) = parse_hours(hours)?;
    }
    l.check()
}

fn parse_hours(text: &str) -> Result<(u64, u64)> {
    if text.trim() == "always" {
        return Ok((0, 0));
    }
    let time = |t: &str| {
        let (h, m) = t.trim().split_once(':')?;
        let (h, m): (u64, u64) = (h.parse().ok()?, m.parse().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    text.split_once('-')
        .and_then(|(a, b)| Some((time(a)?, time(b)?)))
        .filter(|(a, b)| a != b)
        .ok_or_else(|| {
            ArchiveError::invalid(
                "the hours are like 22:00-06:00 in the time of the worker, or always",
            )
        })
}

fn hours(l: &Limits) -> String {
    if l.from == l.to {
        return "always".into();
    }
    let t = |m: u64| format!("{:02}:{:02}", m / 60, m % 60);
    format!("{}-{}", t(l.from), t(l.to))
}

/// An order as people and programs read it.
pub fn order_shown(number: u64, o: &Order) -> Value {
    let l = &o.limits;
    json!({
        "number": number, "mode": o.mode.name(),
        "kinds": if l.kinds.is_empty() { KINDS.map(String::from).to_vec() } else { l.kinds.clone() },
        "cores": l.cores, "memoryMiB": l.memory_mib, "diskMiB": l.disk_mib, "hours": hours(l),
    })
}

/// What the devices view shows of each worker, by its identifier. `followed`
/// is whether the worker says that it has the last order. A note that does
/// not pass the check counts as none.
pub fn shown(s: &Session, workers: &[wire::Worker]) -> Value {
    let mut all = serde_json::Map::new();
    for w in workers {
        let Ok(id) = Id::parse_hex(&w.device_id) else {
            continue;
        };
        let order = w.order.as_ref().and_then(|o| order_for(s, id, o).ok());
        let report = w.report.as_ref().and_then(|r| {
            let (note, content) = open(s, id, Kind::Report, r).ok()?;
            Some((note.number, Report::decode(&content).ok()?))
        });
        let followed = match (&order, &report) {
            (None, _) => true,
            (Some((n, _)), Some((_, r))) => r.order == *n,
            (Some(_), None) => false,
        };
        let mut v = json!({ "followed": followed });
        if let Some((n, o)) = &order {
            v["order"] = order_shown(*n, o);
        }
        if let Some((at, r)) = &report {
            let per = |list: &[u64; 3]| {
                let mut m = serde_json::Map::new();
                for (k, n) in KINDS.iter().zip(list) {
                    m.insert(k.to_string(), json!(n));
                }
                Value::Object(m)
            };
            let offset = match r.offset {
                o if o >= 1440 => -((o - 1440) as i64),
                o => o as i64,
            };
            v["report"] = json!({
                "at": at, "state": r.state, "doing": r.doing, "since": r.since,
                "done": per(&r.done), "failed": per(&r.failed),
                "cacheBytes": r.cache_bytes, "freeBytes": r.free_bytes,
                "load": r.load, "cores": r.cores,
                "memoryFree": r.memory_free, "memory": r.memory,
                "encoder": r.encoder, "utcOffsetMinutes": offset,
            });
        }
        v["words"] = json!(words(
            order.as_ref().map(|(_, o)| o),
            report.as_ref().map(|(_, r)| r),
            followed
        ));
        all.insert(w.device_id.clone(), v);
    }
    Value::Object(all)
}

/// The same in sentences, for the devices view of every client.
fn words(order: Option<&Order>, report: Option<&Report>, followed: bool) -> Vec<String> {
    let mut out = Vec::new();
    let kind = |k: &str| match k {
        "video" => "copies of videos",
        "index" => "the search index",
        _ => "previews",
    };
    if let Some(r) = report {
        out.push(match r.state.as_str() {
            "working" => format!("Works on {}.", kind(&r.doing)),
            "paused" => "Paused.".into(),
            "drained" => "Drained: it has ended its work and takes no more.".into(),
            "off-hours" => "Waits for its hours.".into(),
            _ => "Idle.".to_string(),
        });
    }
    if let (Some(o), false) = (order, followed) {
        out.push(format!(
            "It has not confirmed the last order yet, which is to {}.",
            o.mode.name()
        ));
    }
    if let Some(r) = report {
        let (done, failed) = (r.done.iter().sum::<u64>(), r.failed.iter().sum::<u64>());
        let jobs = if done == 1 { "job" } else { "jobs" };
        out.push(match failed {
            0 => format!("{done} {jobs} done since it started."),
            _ => format!("{done} {jobs} done and {failed} failed since it started."),
        });
        let size = |b: u64| match b >> 30 {
            0 => format!("{} MiB", b >> 20),
            _ => format!("{:.1} GiB", b as f64 / f64::from(1 << 30)),
        };
        out.push(format!(
            "Keeps {} on its disk, {} are free. Load {} %, {} of {} memory free.",
            size(r.cache_bytes),
            size(r.free_bytes),
            r.load,
            size(r.memory_free),
            size(r.memory)
        ));
    }
    if let Some(l) = order
        .map(|o| &o.limits)
        .filter(|l| **l != Limits::default())
    {
        let mut parts = Vec::new();
        if !l.kinds.is_empty() {
            let kinds: Vec<&str> = l.kinds.iter().map(|k| kind(k)).collect();
            parts.push(format!("only {}", kinds.join(" and ")));
        }
        for (n, what) in [
            (l.cores, "processor cores"),
            (l.memory_mib, "MiB of memory"),
            (l.disk_mib, "MiB of disk for a job"),
        ] {
            if n > 0 {
                parts.push(format!("at most {n} {what}"));
            }
        }
        if l.from != l.to {
            parts.push(format!(
                "from {} in its own time",
                hours(l).replace('-', " to ")
            ));
        }
        out.push(format!("Limits: {}.", parts.join(", ")));
    }
    out
}

/// The kind of work of a recipe, for the limits and the counts.
pub fn kind_of(recipe: drive_client::media::Recipe) -> &'static str {
    use drive_client::media::{VIDEO_POSTER, VIDEO_PROXY, VIDEO_PROXY_LOW, VIDEO_SCRUB};
    use drive_protocol::worker::{PREVIEWS, VIDEO};
    if recipe == drive_client::content::CONTENT_INDEX {
        INDEX
    } else if [VIDEO_PROXY, VIDEO_PROXY_LOW, VIDEO_SCRUB].contains(&recipe) {
        VIDEO
    } else {
        debug_assert!(recipe == VIDEO_POSTER || !recipe.id.starts_with("video"));
        PREVIEWS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_leaves_the_rest_of_an_order() {
        let mut o = Order::default();
        amend(
            &mut o,
            &json!({"mode": "pause", "cores": 2, "hours": "22:00-06:30"}),
        )
        .unwrap();
        amend(&mut o, &json!({"mode": "run", "kinds": ["video", "video"]})).unwrap();
        assert_eq!(o.mode, Mode::Run);
        assert_eq!((o.limits.cores, o.limits.from, o.limits.to), (2, 1320, 390));
        assert_eq!(o.limits.kinds, ["video"]);
        assert_eq!(order_shown(1, &o)["hours"], "22:00-06:30");
        amend(
            &mut o,
            &json!({"kinds": ["video", "index", "previews"], "hours": "always"}),
        )
        .unwrap();
        assert!(o.limits.kinds.is_empty() && o.limits.is_time(5));
        for bad in [
            json!({"mode": "stop"}),
            json!({"hours": "25:00-26:00"}),
            json!({"hours": "10:00-10:00"}),
            json!({"kinds": ["mining"]}),
            json!({"memoryMiB": 8}),
            json!({"cores": "many"}),
        ] {
            assert!(amend(&mut o.clone(), &bad).is_err(), "{bad}");
        }
    }
}
