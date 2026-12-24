//! Moves between the own vault and the shared folders (TeamSharing.
//! makingShared). A move is recorded before its first step and goes on after
//! any stop. The source goes to the trash last, after every copy was read
//! back; until then the files are in both places, and the state says so.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use drive_archive::model::caps;
use drive_archive::{ArchiveError, Digest, ErrorKind, Id};
use drive_client::between::{self, Move};
use drive_client::view::{commit_all, has_caps};
use drive_client::{Session, StagedVersion};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::daemon::Daemon;
use crate::held::unauthorized;
use crate::journal::Journal;
use crate::paths::write_private;

/// The people who gain access changed since the person was asked. Its code is
/// `audience`.
pub(crate) const AUDIENCE: &str = "confirm who gains access: ";
/// The files of one signed revision, and about their bytes.
const FILES: usize = 32;
const BYTES: u64 = 64 << 20;
const FOLDERS: usize = 500;
/// After the service did not answer.
const PAUSE: Duration = Duration::from_secs(5);

#[derive(Clone, Serialize, Deserialize)]
struct Moving {
    #[serde(rename = "move")]
    plan: Move,
    /// moving, failed, complete or canceled.
    state: String,
    reason: String,
    /// What is moved, for the list.
    title: String,
    at: u64,
}

/// The moves of this computer, in memory while it is unlocked.
#[derive(Default)]
pub(crate) struct Moves {
    list: BTreeMap<String, Moving>,
    /// The service did not answer: nothing is tried before this time.
    pause: Option<Instant>,
    waits: Option<String>,
    /// Counts the locks: a step from before one records nothing.
    era: u64,
}

impl Moves {
    pub fn evict(&mut self) {
        *self = Self {
            era: self.era + 1,
            ..Self::default()
        };
    }
}

/// Why a step did not finish.
enum Halt {
    /// It goes on by itself.
    Wait(String),
    Failed(String),
    /// Canceled, or the computer was locked.
    Gone,
}

impl From<ArchiveError> for Halt {
    fn from(e: ArchiveError) -> Self {
        let waits = e.kind == ErrorKind::Access
            || unauthorized(&e)
            || e.message.contains("staleHead")
            || e.message == crate::held::LOCKED;
        if waits {
            Halt::Wait(e.message)
        } else {
            Halt::Failed(e.message)
        }
    }
}

/// Said of a vault that is not at hand now.
fn closed(e: String) -> Halt {
    if e == crate::held::REMOVED {
        Halt::Failed(e)
    } else {
        Halt::Wait(e)
    }
}

impl Daemon {
    fn moves_dir(&self) -> PathBuf {
        self.paths.state.join("shared").join("moves")
    }

    fn moves(&self) -> std::sync::MutexGuard<'_, Moves> {
        self.shares.moves.lock().expect("moves")
    }

    /// Reads the records after an unlock.
    pub(crate) fn load_moves(&self) {
        let Ok(key) = self.ring_key() else { return };
        let files = fs::read_dir(self.moves_dir());
        for f in files.into_iter().flatten().flatten() {
            let id = f.file_name().to_string_lossy().into_owned();
            if Id::parse_hex(&id).is_err() {
                continue;
            }
            let read = fs::read(f.path()).map_err(|e| e.to_string());
            match read.and_then(|b| Journal::unseal_large::<Moving>(&key, &b)) {
                Ok(m) => {
                    self.moves().list.insert(id, m);
                }
                Err(e) => eprintln!("the record of a move does not open: {e}"),
            }
        }
    }

    fn record(&self, id: &str, m: &Moving) -> Result<(), String> {
        crate::shared::private_dir(&self.moves_dir())?;
        let sealed = Journal::seal(&self.ring_key()?, m);
        write_private(&self.moves_dir().join(id), &sealed)
    }

    /// Records a step and shows it, unless the move ended meanwhile.
    fn note_move(&self, id: &str, era: u64, m: &Moving) -> Result<(), Halt> {
        let mut all = self.moves();
        let there = all.list.get(id).is_some_and(|x| x.state == "moving");
        if all.era != era || !there {
            return Err(Halt::Gone);
        }
        self.record(id, m).map_err(Halt::Wait)?;
        all.list.insert(id.into(), m.clone());
        Ok(())
    }

    /// The daemon of a vault: the own one, or a shared folder.
    fn holder(self: &Arc<Self>, vault: &str) -> Result<Arc<Daemon>, String> {
        if self.vault_id().as_deref() == Some(vault) {
            return Ok(self.clone());
        }
        Ok(self.shares.get(vault)?.daemon.clone())
    }

    fn side(self: &Arc<Self>, v: &Value) -> Result<Arc<Daemon>, String> {
        match v.as_str() {
            None => Ok(self.clone()),
            Some(id) => self.holder(id),
        }
    }

    /// Moves files and folders into another vault. The first call only says
    /// what would happen and who gains access; the second one repeats the
    /// `confirm` of that answer.
    pub fn share_move(self: &Arc<Self>, req: &Value) -> Result<Value, String> {
        let (from, to) = (self.side(&req["from"])?, self.side(&req["to"])?);
        let copy = req["copy"] == true;
        let s = from.fresh().map_err(|e| e.message)?;
        let t = to.fresh().map_err(|e| e.message)?;
        if !has_caps(&t, caps::CONTRIBUTE) {
            return Err("you may only read the folder that would receive the files".into());
        }
        if !copy && !has_caps(&s, caps::CONTRIBUTE) {
            return Err("you may only read this folder; copy the files instead".into());
        }
        let id = |s: &Session, v: &Value| -> Result<Id, String> {
            let text = v.as_str().ok_or("the request needs files or folders")?;
            if text.starts_with('/') {
                s.resolve(text).map_err(|e| e.message)
            } else {
                Id::parse_hex(text).map_err(|e| e.message)
            }
        };
        let items = req["items"].as_array().cloned().unwrap_or_default();
        let chosen: Vec<Id> = items.iter().map(|v| id(&s, v)).collect::<Result<_, _>>()?;
        if chosen.is_empty() {
            return Err("choose files or folders to move".into());
        }
        let dest = match &req["dest"] {
            Value::Null => t.state.root(),
            v => id(&t, v)?,
        };
        let becomes = req["becomes"] == true;
        let plan = between::plan(&s, &chosen, &t, dest, copy, becomes).map_err(|e| e.message)?;

        // The people of the signed history, not of a list of the service. The
        // invited ones have no key yet and are named as well.
        let me = t.own_person();
        let mut gains: Vec<(String, String)> = Vec::new();
        if me.is_some() {
            gains.push(("the owner of the folder".into(), "owner".into()));
        }
        for p in t.people() {
            let is_me = me.as_ref().is_some_and(|m| m.1 == p.member);
            if !is_me && p.devices.iter().any(|d| d.2) {
                gains.push((p.name, p.role.word().into()));
            }
        }
        if t.keys.owner.is_some() && self.vault_id().as_deref() != Some(&t.state.vault_id) {
            let people =
                to.reading(|s, r| drive_remote::sharing::people(s, r).map_err(|e| e.message))?;
            for p in people["people"].as_array().into_iter().flatten() {
                let waits = matches!(p["state"].as_str(), Some("invited" | "active"));
                if waits && p["devices"].as_array().is_none_or(|d| d.is_empty()) {
                    let word = |k: &str| p[k].as_str().unwrap_or("?").to_string();
                    gains.push((format!("{} (invited)", word("name")), word("role")));
                }
            }
        }
        gains.sort();
        let (files, bytes, ..) = plan.counts();
        let folders = plan.items.iter().filter(|i| i.version.is_none()).count();
        let mut text = format!("{} {}\n", t.state.vault_id, copy);
        for (name, role) in &gains {
            text += &format!("{role} {name}\n");
        }
        let confirm = Digest::of(text.as_bytes()).hex();
        let shown = json!({
            "files": files, "folders": folders, "bytes": bytes, "copy": copy, "confirm": confirm,
            "gains": gains.iter().map(|(name, role)| json!({ "name": name, "role": role }))
                .collect::<Vec<_>>(),
            "destination": drive_client::view::name_of_vault(&t),
            "note": if copy {
                "The files stay where they are, and a copy goes there."
            } else {
                "Each file is copied and read back before the source goes to the trash. Earlier \
                 versions stay with the source, in its trash."
            },
        });
        match req["confirm"].as_str() {
            None => return Ok(shown),
            Some(c) if c != confirm => {
                let names: Vec<_> = gains.iter().map(|g| g.0.as_str()).collect();
                return Err(format!("{AUDIENCE}{}", names.join(", ")));
            }
            Some(_) => {}
        }
        if self.vault_id().as_deref() != Some(&t.state.vault_id) {
            self.check_told(&t.state.vault_id)?;
        }
        let first = s.catalog.display_path(plan.tops[0]);
        let m = Moving {
            title: match plan.tops.len() {
                1 => first,
                n => format!("{first} and {} more", n - 1),
            },
            plan,
            state: "moving".into(),
            reason: String::new(),
            at: drive_client::system_clock(),
        };
        let id = Id::random().hex();
        // The record comes before the first step.
        self.record(&id, &m)?;
        self.moves().list.insert(id.clone(), m);
        self.wake();
        let mut r = shown;
        r["move"] = json!(id);
        Ok(r)
    }

    pub(crate) fn moves_use(&self, vault: &str) -> bool {
        let all = self.moves();
        let mut open = all.list.values().filter(|m| m.state == "moving");
        open.any(|m| m.plan.from.hex() == vault || m.plan.to.hex() == vault)
    }

    pub(crate) fn moves_status(&self) -> Value {
        let all = self.moves();
        let of = |(id, m): (&String, &Moving)| {
            let (files, bytes, done, bytes_done) = m.plan.counts();
            let waits = all.waits.clone().filter(|_| m.state == "moving");
            json!({
                "move": id, "from": m.plan.from.hex(), "to": m.plan.to.hex(),
                "title": m.title, "copy": m.plan.keep_source, "state": m.state,
                "reason": if m.reason.is_empty() { waits } else { Some(m.reason.clone()) },
                "files": files, "filesDone": done, "bytes": bytes, "bytesDone": bytes_done,
                // Something of it may be at both sides.
                "both": m.state != "complete" && m.plan.items.iter().any(|i| i.done),
                "at": m.at,
            })
        };
        json!(all.list.iter().map(of).collect::<Vec<_>>())
    }

    /// Lets a move that failed try again, ends one, or takes an ended one off
    /// the list.
    pub fn change_move(&self, id: &str, what: &str) -> Result<Value, String> {
        let mut all = self.moves();
        let mut m = all.list.get(id).cloned().ok_or("there is no such move")?;
        match (what, m.state.as_str()) {
            ("resume", "failed" | "canceled") => {
                m.state = "moving".into();
                m.reason.clear();
                all.pause = None;
            }
            ("cancel", "moving" | "failed") => {
                m.state = "canceled".into();
                m.reason = "the source stays; copies that were made stay at the destination".into();
            }
            ("forget", "complete" | "canceled" | "failed") => {
                fs::remove_file(self.moves_dir().join(id)).map_err(|e| e.to_string())?;
                all.list.remove(id);
                return Ok(json!({ "forgotten": id }));
            }
            (_, state) => return Err(format!("the move is {state}")),
        }
        self.record(id, &m)?;
        let state = m.state.clone();
        all.list.insert(id.into(), m);
        drop(all);
        self.wake();
        Ok(json!({ "move": id, "state": state }))
    }

    pub(crate) fn moves_due(self: &Arc<Self>) {
        let due = {
            let all = self.moves();
            all.pause.is_none_or(|t| t <= Instant::now())
                && all.list.values().any(|m| m.state == "moving")
        };
        if !due || !self.ring_open() {
            return;
        }
        self.beside("moves", |me| {
            let (era, ids) = {
                let all = me.moves();
                let open = all.list.iter().filter(|m| m.1.state == "moving");
                (all.era, open.map(|m| m.0.clone()).collect::<Vec<_>>())
            };
            for id in ids {
                let halt = me.run_move(&id, era);
                let mut all = me.moves();
                if all.era != era {
                    return;
                }
                all.waits = None;
                match halt {
                    Ok(()) | Err(Halt::Gone) => {}
                    Err(Halt::Wait(e)) => {
                        all.waits = Some(e);
                        all.pause = Some(Instant::now() + PAUSE);
                    }
                    Err(Halt::Failed(e)) => {
                        let Some(mut m) = all.list.get(&id).cloned() else {
                            continue;
                        };
                        m.state = "failed".into();
                        m.reason = e;
                        let _ = me.record(&id, &m);
                        all.list.insert(id, m);
                    }
                }
            }
        });
    }

    fn run_move(self: &Arc<Self>, id: &str, era: u64) -> Result<(), Halt> {
        let mut m = self.moves().list.get(id).cloned().ok_or(Halt::Gone)?;
        let from = self.holder(&m.plan.from.hex()).map_err(closed)?;
        let to = self.holder(&m.plan.to.hex()).map_err(closed)?;
        from.fresh()?;
        to.fresh()?;
        loop {
            while let Some(first) = m.plan.next() {
                self.move_some(&from, &to, &mut m.plan, first)?;
                self.note_move(id, era, &m)?;
                self.fault("move-step");
            }
            self.fault("move-before-trash");
            // Against the head that the trash is signed on: what changed there
            // since is copied first.
            let mut more = false;
            // A cancel that came until now counts.
            self.note_move(id, era, &m)?;
            from.changing(|s| {
                commit_all(s, &[], |s| match m.plan.trash(s)? {
                    Some(ops) => Ok(ops),
                    None => {
                        more = true;
                        Ok(Vec::new())
                    }
                })
            })?;
            self.fault("move-after-trash");
            if !more {
                break;
            }
            self.note_move(id, era, &m)?;
        }
        m.state = "complete".into();
        self.note_move(id, era, &m)?;
        from.wake();
        to.wake();
        Ok(())
    }

    /// Copies the next folders or files with one revision, and reads each
    /// file back.
    fn move_some(
        &self,
        from: &Daemon,
        to: &Daemon,
        plan: &mut Move,
        first: usize,
    ) -> Result<(), Halt> {
        let is_file = plan.items[first].version.is_some();
        let (most, mut bytes) = (if is_file { FILES } else { FOLDERS }, 0);
        let mut group = Vec::new();
        for (n, i) in plan.items.iter().enumerate().skip(first) {
            if group.len() == most || i.version.is_some() != is_file || bytes >= BYTES {
                break;
            }
            if !i.done {
                bytes += i.size;
                group.push(n);
            }
        }
        let s = from.last().map_err(closed)?;
        let t = to.last().map_err(closed)?;
        let mut staged: BTreeMap<usize, StagedVersion> = BTreeMap::new();
        for n in &group {
            let item = &plan.items[*n];
            if is_file && !between::is_there(&s, &t, item)? {
                staged.insert(*n, between::stage(&s, &t, item)?);
            }
        }
        drop(t);
        let list: Vec<StagedVersion> = staged.values().cloned().collect();
        to.changing(|t| {
            commit_all(t, &list, |t| {
                let mut ops = Vec::new();
                for n in &group {
                    let item = &plan.items[*n];
                    if !is_file || staged.contains_key(n) {
                        ops.extend(between::add(t, item, staged.get(n))?);
                    }
                }
                Ok(ops)
            })
        })?;
        self.fault("move-after-copy");
        let t = to.last().map_err(closed)?;
        for n in group {
            if is_file {
                between::verify(&s, &t, &plan.items[n])?;
            }
            plan.items[n].done = true;
        }
        Ok(())
    }
}
