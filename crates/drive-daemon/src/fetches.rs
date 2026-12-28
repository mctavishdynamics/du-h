//! Files that the server downloads from the web (RemoteDownload). The daemon
//! asks for them, shows them, and finishes those whose files have arrived,
//! also what another device began, and with no window open. In the same way
//! the server unzips a ZIP file of the vault.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_archive::model::caps;
use drive_archive::Id;
use drive_client::view::has_caps;
use drive_protocol::fetch::{Found, Record};
use drive_remote::fetch::{found_shown, saved, source_of, Choice, Due, Fetching, Step};
use serde_json::{json, Value};

use crate::daemon::Daemon;

/// While something moves, and while nothing does.
const SOON: Duration = Duration::from_secs(2);
const LATER: Duration = Duration::from_secs(60);
/// How often it is asked whether the server has a fetcher.
const ABLE_EVERY: Duration = Duration::from_secs(600);
/// How long an answer about a link is good for a start.
const KEPT: Duration = Duration::from_secs(3600);
/// How often a step fails before a person has to try it again.
const TRIES: u32 = 8;
/// The files of one step of finishing.
const FILES: usize = 20;

/// What the server can do.
#[derive(Clone, Copy, Default, PartialEq)]
struct Able {
    link: bool,
    unzip: bool,
}

#[derive(Default)]
pub(crate) struct Fetches {
    /// What was found at links, for the start.
    looks: Vec<(String, Instant, Found)>,
    able: Option<(Able, Instant)>,
    due: Option<Instant>,
    /// The rows that clients see.
    list: Vec<Value>,
    records: HashMap<Id, Record>,
    /// Those that are over, for whoever waits for one.
    over: Vec<(Id, Value)>,
    /// What went wrong here, how often, and when it is tried again.
    trouble: HashMap<Id, (u32, Instant, String)>,
}

impl Fetches {
    fn can(&self) -> Able {
        self.able.map(|a| a.0).unwrap_or_default()
    }

    fn end(&mut self, id: Id, how: Value) {
        self.trouble.remove(&id);
        if !self.over.iter().any(|(o, _)| *o == id) {
            self.over.push((id, how));
        }
        let old = self.over.len().saturating_sub(100);
        self.over.drain(..old);
    }

    fn failed(&mut self, id: Id, why: String) {
        let t = self
            .trouble
            .entry(id)
            .or_insert((0, Instant::now(), String::new()));
        t.0 += 1;
        t.1 = Instant::now() + Duration::from_secs(5 << t.0.min(7));
        t.2 = why;
    }

    fn waits(&self, id: &Id) -> bool {
        let t = self.trouble.get(id);
        t.is_some_and(|t| t.0 >= TRIES || t.1 > Instant::now())
    }
}

impl Daemon {
    fn fetches_of(&self) -> std::sync::MutexGuard<'_, Fetches> {
        self.fetches.lock().expect("fetches")
    }

    /// The requests of clients about downloads from the web.
    pub(crate) fn fetch_op(
        self: &Arc<Self>,
        op: &str,
        req: &Value,
    ) -> Option<Result<Value, String>> {
        let id = || {
            let id = req["id"].as_str().ok_or("the request needs id")?;
            self.fetch_named(id)
        };
        Some(match op {
            "fetch-look" => match req["url"].as_str() {
                Some(url) => self.fetch_look(url),
                None => Err("the request needs url".into()),
            },
            // The person agreed that the server reads this file meanwhile.
            "unzip-look" => self.unzip_look(req),
            "fetch-start" => self.fetch_start(req),
            // Without a word to the service, for one that asks each second.
            "fetches" if req["known"] == true => Ok(self.fetches_known()),
            "fetches" => self.fetches(),
            "fetch-again" => id().and_then(|id| self.fetch_again(id)),
            "fetch-end" => id().and_then(|id| self.fetch_end(id)),
            _ => return None,
        })
    }

    /// The download that a person names by the first part of its number.
    fn fetch_named(&self, id: &str) -> Result<Id, String> {
        if let Ok(id) = Id::parse_hex(id) {
            return Ok(id);
        }
        self.fetches_read()?;
        let f = self.fetches_of();
        let all = f.records.keys().filter(|k| k.hex().starts_with(id));
        match all.copied().collect::<Vec<_>>()[..] {
            [one] if id.len() >= 4 => Ok(one),
            _ => Err(format!("there is no one download {id}")),
        }
    }

    fn fetch_look(&self, url: &str) -> Result<Value, String> {
        let vault = self.last()?.state.vault();
        let found = self.device_remote()?.look_at(vault, url);
        Ok(self.keep_look(found.map_err(|e| e.message)?))
    }

    /// Lets the server look into a ZIP file of the vault, by path or id.
    fn unzip_look(&self, req: &Value) -> Result<Value, String> {
        let (found, folder) = self.reading(|s, remote| {
            let say = |e: drive_archive::ArchiveError| e.message;
            let node = match (req["id"].as_str(), req["path"].as_str()) {
                (Some(id), _) => Id::parse_hex(id).map_err(say)?,
                (_, Some(path)) => s.resolve(path).map_err(say)?,
                _ => return Err("the request needs path or id".into()),
            };
            let of = source_of(s, node).map_err(say)?;
            let folder = s.catalog.nodes.get(&node).map(|n| n.parent);
            let found = remote.look_into(s, &of).map_err(say)?;
            Ok((found, folder))
        })?;
        let mut shown = self.keep_look(found);
        // Beside the ZIP file, unless the person chooses another.
        shown["folder"] = json!(folder.map(|f| f.hex()));
        Ok(shown)
    }

    fn keep_look(&self, found: Found) -> Value {
        let mut shown = found_shown(&found);
        let id = Id::random().hex();
        shown["look"] = json!(id);
        let mut f = self.fetches_of();
        f.looks.retain(|l| l.1.elapsed() < KEPT);
        let old = f.looks.len().saturating_sub(7);
        f.looks.drain(..old);
        f.looks.push((id, Instant::now(), found));
        shown
    }

    fn fetch_start(self: &Arc<Self>, req: &Value) -> Result<Value, String> {
        let look = req["look"].as_str().ok_or("the request needs look")?;
        let found = {
            let f = self.fetches_of();
            let one = f.looks.iter().find(|l| l.0 == look && l.1.elapsed() < KEPT);
            one.map(|l| l.2.clone())
        };
        let found = found.ok_or("Look at the link again: this was too long ago.")?;
        let dest = match req["destId"].as_str() {
            Some(id) => self.folder_path(id)?,
            None => req["dest"].as_str().unwrap_or("/").to_string(),
        };
        let info = self.reading(|s, remote| {
            let choice = Choice {
                folder: s.resolve(&dest).map_err(|e| e.message)?,
                name: req["name"].as_str().map(Into::into),
                unzip: req["unzip"] == true,
            };
            remote
                .start_fetch(s, &found, &choice, None)
                .map_err(|e| e.message)
        })?;
        self.fetches_of().looks.retain(|l| l.0 != look);
        self.fetches_read()?;
        // How far it is, from now on. The next look may be a minute away.
        self.fetches_soon();
        Ok(json!({ "id": info.fetch_id }))
    }

    /// The list as the service has it now.
    fn fetches(self: &Arc<Self>) -> Result<Value, String> {
        self.fetches_read()?;
        Ok(self.fetches_known())
    }

    fn fetches_known(&self) -> Value {
        let f = self.fetches_of();
        let over: Vec<_> = f
            .over
            .iter()
            .map(|(id, how)| json!({ "id": id.hex(), "how": how }))
            .collect();
        json!({ "able": f.can().link, "unzips": f.can().unzip, "fetches": f.list, "over": over })
    }

    fn fetch_again(self: &Arc<Self>, id: Id) -> Result<Value, String> {
        let one = self.fetches_read()?.into_iter().find(|f| f.id == id);
        let one = one.ok_or("this download is over")?;
        self.fetches_of().trouble.remove(&id);
        // Its files are here, and only the end went wrong.
        if one.due(&*self.last()?) == Due::Finish {
            self.fetches_soon();
            return Ok(json!({ "id": id.hex() }));
        }
        let new = self.fetch_replace(&one)?;
        self.fetches_read()?;
        Ok(json!({ "id": new.hex() }))
    }

    fn fetch_replace(&self, one: &Fetching) -> Result<Id, String> {
        let info = self.reading(|s, remote| remote.fetch_again(s, one).map_err(|e| e.message))?;
        let new = Id::parse_hex(&info.fetch_id).map_err(|e| e.message)?;
        let how = json!({ "state": "replaced", "by": new.hex() });
        self.fetches_of().end(one.id, how);
        Ok(new)
    }

    fn fetch_end(self: &Arc<Self>, id: Id) -> Result<Value, String> {
        let vault = self.last()?.state.vault();
        self.device_remote()?
            .end_fetch(vault, id)
            .map_err(|e| e.message)?;
        self.fetches_of().end(id, json!({ "state": "canceled" }));
        self.fetches_read()?;
        Ok(json!({}))
    }

    pub(crate) fn fetches_soon(&self) {
        self.fetches_of().due = None;
        self.wake();
    }

    /// Reads the list and sees which are over.
    fn fetches_read(&self) -> Result<Vec<Fetching>, String> {
        let s = self.last()?;
        if !has_caps(&s, caps::CONTRIBUTE) {
            *self.fetches_of() = Fetches::default();
            return Ok(Vec::new());
        }
        let remote = self.device_remote()?;
        let all = remote.fetches(&s).map_err(|e| e.message)?;
        let known = self
            .fetches_of()
            .able
            .filter(|a| a.0.link && a.1.elapsed() < ABLE_EVERY);
        let able = match known {
            Some(a) => a,
            None => {
                let key = remote.fetcher(s.state.vault()).map_err(|e| e.message)?;
                let able = Able {
                    link: key.is_some(),
                    unzip: key.is_some_and(|k| k.unzips),
                };
                (able, Instant::now())
            }
        };
        let gone: Vec<(Id, Record)> = {
            let mut f = self.fetches_of();
            let there = |id: &Id| all.iter().any(|a| a.id == *id);
            let gone: Vec<Id> = f.records.keys().filter(|id| !there(id)).copied().collect();
            gone.iter()
                .filter_map(|id| Some((*id, f.records.remove(id)?)))
                .collect()
        };
        // Another device may have saved it: then the files are in the vault.
        let now = match gone.is_empty() {
            true => s,
            false => self.fresh().map_err(|e| e.message)?,
        };
        let mut f = self.fetches_of();
        for (id, record) in gone {
            let how = match saved(&record, &now) {
                Some(node) => json!({ "state": "saved", "name": record.name, "node": node.hex() }),
                None => json!({ "state": "canceled" }),
            };
            f.end(id, how);
        }
        f.able = Some(able);
        f.records = all
            .iter()
            .filter_map(|a| Some((a.id, a.record.clone()?)))
            .collect();
        f.trouble.retain(|id, _| all.iter().any(|a| a.id == *id));
        let list: Vec<Value> = all
            .iter()
            .map(|a| {
                let mut row = a.shown();
                if let Some((n, _, why)) = f.trouble.get(&a.id) {
                    row["trouble"] = json!(why);
                    row["stuck"] = json!(*n >= TRIES);
                }
                row
            })
            .collect();
        let changed = f.list != list;
        f.list = list;
        drop(f);
        if changed {
            self.bell().ring();
        }
        Ok(all)
    }

    /// What a client that listens hears.
    pub(crate) fn fetches_now(&self) -> Value {
        if self.last().is_err() {
            return json!({ "able": false, "unzips": false, "fetches": [] });
        }
        let f = self.fetches_of();
        json!({ "able": f.can().link, "unzips": f.can().unzip, "fetches": f.list })
    }

    /// Looks at the downloads, and finishes what has arrived, beside the
    /// transfers of this computer.
    pub(crate) fn fetches_due(self: &Arc<Self>) {
        if self.last().is_err() || self.fetches_of().due.is_some_and(|d| d > Instant::now()) {
            return;
        }
        self.beside("fetches", |me| {
            // Before the look, so that one who asks meanwhile is heard.
            me.fetches_of().due = Some(Instant::now() + LATER);
            let all = match me.fetches_read() {
                Ok(all) => all,
                Err(_) => return,
            };
            for one in &all {
                let Ok(s) = me.last() else { return };
                let due = one.due(&s);
                if due == Due::Nothing || me.fetches_of().waits(&one.id) {
                    continue;
                }
                let done = match due {
                    Due::Finish => me.fetch_finish(one),
                    _ => me.fetch_replace(one).map(|_| ()),
                };
                if let Err(e) = done {
                    if me.last().is_err() || e == crate::held::AWAY {
                        return;
                    }
                    eprintln!("a download from the web: {e}");
                    me.fetches_of().failed(one.id, e);
                }
            }
            let left = match all.is_empty() {
                true => all,
                false => me.fetches_read().unwrap_or_default(),
            };
            let f = me.fetches_of();
            let moves = |a: &Fetching| a.info.state != "failed" && !f.waits(&a.id);
            let next = left.iter().any(moves).then_some(SOON);
            let again = f
                .trouble
                .values()
                .filter(|t| t.0 < TRIES)
                .map(|t| t.1)
                .min();
            drop(f);
            let now = Instant::now();
            let next = next.or(again.map(|a| a.saturating_duration_since(now)));
            if let Some(next) = next {
                let mut f = me.fetches_of();
                f.due = f.due.map(|d| d.min(now + next));
            }
        });
    }

    fn fetch_finish(&self, one: &Fetching) -> Result<(), String> {
        let remote = self.device_remote()?;
        let going = remote.finish_fetch(&*self.last()?, one);
        let Some(mut going) = going.map_err(|e| e.message)? else {
            return Ok(());
        };
        loop {
            let step = self.changing(|s| remote.finish_step(s, &mut going, FILES));
            match step.map_err(|e: drive_archive::ArchiveError| e.message)? {
                Step::More => {}
                Step::Done(mut told) => {
                    told["state"] = json!("saved");
                    self.fetches_of().end(one.id, told);
                    self.wake();
                    return Ok(());
                }
                Step::Again => return self.fetch_replace(one).map(|_| ()),
            }
        }
    }
}
