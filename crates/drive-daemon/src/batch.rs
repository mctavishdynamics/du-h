//! Uploads of files and whole folders. The daemon walks the folders itself,
//! so that a closed window or terminal leaves nothing half done: the request
//! is in the journal until its jobs are, and goes on after a restart.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use drive_archive::catalog::NodeKind;
use drive_archive::model::{OpKind, Operation};
use drive_archive::{names, Id};
use drive_client::view::{numbered, siblings};
use drive_client::Session;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::daemon::Daemon;
use crate::held::LOCKED;
use crate::journal::{Fingerprint, Journal, Meta};

/// The start of the refusal that a client answers with a choice.
pub(crate) const COLLISION: &str = "name collision: ";
/// The new folders of one signed revision.
const FOLDERS: usize = 500;

/// What happens to a file whose name the folder has already.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Collision {
    /// The person decides: nothing is queued, and a job that meets the name
    /// only when it publishes waits.
    Ask,
    /// It becomes a new version of that file, as every job of before did.
    #[default]
    Version,
    KeepBoth,
    Skip,
}

impl Collision {
    pub fn parse(v: &Value) -> Result<Self, String> {
        match v.as_str() {
            None => Ok(Self::Version),
            Some(_) => serde_json::from_value(v.clone())
                .map_err(|_| "a collision is ask, version, keepBoth or skip".into()),
        }
    }

    /// The rule for a job in the queue: a name that comes later than the
    /// choice of the person is a new question.
    pub(crate) fn queued(self) -> Self {
        match self {
            Self::Version => Self::Version,
            _ => Self::Ask,
        }
    }
}

/// A request to upload, as the journal keeps it, sealed.
#[derive(Serialize, Deserialize)]
struct Batch {
    sources: Vec<PathBuf>,
    /// The identifier of the vault folder.
    folder: String,
    collision: Collision,
}

/// A local tree: each folder and file names its parent among the folders.
#[derive(Default)]
struct Walk {
    folders: Vec<(Option<usize>, String, i64, PathBuf)>,
    files: Vec<(Option<usize>, String, PathBuf, Fingerprint)>,
    skipped: Vec<(PathBuf, String)>,
}

impl Walk {
    /// Adds a source and all below it. Links are not followed: they could
    /// lead out of the folder, or around in it.
    fn add(&mut self, source: &Path) {
        let mut open = vec![(source.to_path_buf(), None)];
        while let Some((path, parent)) = open.pop() {
            if let Err(why) = self.one(&path, parent, &mut open) {
                self.skipped.push((path, why));
            }
        }
    }

    fn one(
        &mut self,
        path: &Path,
        parent: Option<usize>,
        open: &mut Vec<(PathBuf, Option<usize>)>,
    ) -> Result<(), String> {
        let name = path.file_name().ok_or("it has no name")?;
        let name = name.to_str().ok_or("its name is not UTF-8")?.to_string();
        names::check(name.as_bytes()).map_err(|p| format!("{}; rename it", p.text()))?;
        let kind = fs::symlink_metadata(path)
            .map_err(|e| e.to_string())?
            .file_type();
        if kind.is_symlink() {
            return Err("it is a link, which is not followed".into());
        }
        let print = Fingerprint::of(path).map_err(|e| e.to_string())?;
        if kind.is_dir() {
            let mut below = fs::read_dir(path)
                .and_then(|d| {
                    d.map(|e| e.map(|e| e.path()))
                        .collect::<Result<Vec<_>, _>>()
                })
                .map_err(|e| e.to_string())?;
            below.sort();
            let me = self.folders.len();
            self.folders
                .push((parent, name, print.mtime_ns, path.to_path_buf()));
            open.extend(below.into_iter().rev().map(|p| (p, Some(me))));
        } else if kind.is_file() {
            // Said now and not by a job that fails later.
            fs::File::open(path).map_err(|e| e.to_string())?;
            self.files.push((parent, name, path.to_path_buf(), print));
        } else {
            return Err("it is no file and no folder".into());
        }
        Ok(())
    }
}

/// What an upload does to the vault, decided on one state of it.
#[derive(Default)]
struct Plan {
    create: Vec<Operation>,
    /// The source, its folder in the vault, its name there and its rule.
    files: Vec<(PathBuf, Id, String, Fingerprint, Collision)>,
    skipped: Vec<(PathBuf, String)>,
    /// Files with a name that is taken, when the person is to decide.
    asked: Vec<String>,
}

fn plan(s: &Session, walk: &Walk, top: Id, rule: Collision) -> Plan {
    type Names = HashMap<String, (Vec<u8>, Option<Id>, NodeKind)>;
    let mut known: HashMap<Id, Names> = HashMap::new();
    let there = |folder: Id| -> Names {
        siblings(s, folder)
            .into_iter()
            .map(|(key, name, id, kind)| (key, (name, Some(id), kind)))
            .collect()
    };
    let mut p = Plan::default();
    let alike = |name: &[u8]| {
        format!(
            "it looks like {} there; rename one",
            String::from_utf8_lossy(name)
        )
    };
    let mut ids: Vec<Option<Id>> = Vec::new();
    let place = |parent: &Option<usize>, ids: &[Option<Id>]| match parent {
        Some(i) => ids[*i],
        None => Some(top),
    };
    for (parent, name, mtime, path) in &walk.folders {
        let Some(parent) = place(parent, &ids) else {
            // Its parent is in the list of what is left out.
            ids.push(None);
            continue;
        };
        let names = known.entry(parent).or_insert_with(|| there(parent));
        let key = names::collision_key(name);
        let id = match names.get(&key) {
            Some((n, Some(id), NodeKind::Folder)) if n == name.as_bytes() => Some(*id),
            Some((n, ..)) => {
                let why = if n == name.as_bytes() {
                    "a file has this name there".into()
                } else {
                    alike(n)
                };
                p.skipped.push((path.clone(), why));
                None
            }
            None => {
                let id = Id::random();
                let mut op = Operation::new(OpKind::CreateFolder, id);
                op.parent_id = Some(parent);
                op.name = Some(name.as_bytes().to_vec());
                op.mtime_ns = Some(*mtime);
                p.create.push(op);
                names.insert(key, (name.clone().into(), Some(id), NodeKind::Folder));
                known.insert(id, Names::new());
                Some(id)
            }
        };
        ids.push(id);
    }
    for (parent, name, path, print) in &walk.files {
        let Some(parent) = place(parent, &ids) else {
            continue;
        };
        let names = known.entry(parent).or_insert_with(|| there(parent));
        let key = names::collision_key(name);
        let mut name = name.clone();
        let mut later = rule.queued();
        match names.get(&key) {
            None => {}
            Some((n, _, NodeKind::File)) if n == name.as_bytes() => match rule {
                Collision::Version => {}
                Collision::Skip => {
                    p.skipped
                        .push((path.clone(), "the folder has this name already".into()));
                    continue;
                }
                Collision::KeepBoth => {
                    name = numbered(&name, &names.keys().cloned().collect());
                }
                Collision::Ask => {
                    p.asked.push(name.clone());
                    // Only after a restart it is queued, and waits then.
                    later = Collision::Ask;
                }
            },
            Some((n, ..)) if n == name.as_bytes() => {
                p.skipped
                    .push((path.clone(), "a folder has this name there".into()));
                continue;
            }
            Some((n, ..)) => {
                p.skipped.push((path.clone(), alike(n)));
                continue;
            }
        }
        names.insert(
            names::collision_key(&name),
            (name.clone().into(), None, NodeKind::File),
        );
        p.files.push((path.clone(), parent, name, *print, later));
    }
    p
}

impl Daemon {
    /// Queues files and folders with all that they hold into a vault folder.
    /// Missing folders are made and empty ones kept. The answer names the
    /// jobs, and what was left out and why.
    pub fn upload_all(
        &self,
        sources: &[PathBuf],
        dest: &str,
        collision: Collision,
    ) -> Result<Value, String> {
        if sources.is_empty() {
            return Err("name the files and folders to upload".into());
        }
        let sources = sources
            .iter()
            .map(|p| fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display())))
            .collect::<Result<Vec<_>, _>>()?;
        let batch = Batch {
            sources,
            folder: {
                let s = self.last()?;
                s.resolve(dest).map_err(|e| e.message)?.hex()
            },
            collision,
        };
        let key = self.read_keys(|k| k.journal_key())?;
        let id = self.journal().add_batch(&Journal::seal(&key, &batch))?;
        let done = self.run_batch(id, &batch, false);
        if done.is_err() {
            self.journal().end_batch(id)?;
        }
        done
    }

    /// Goes on with the requests that a stop cut in two.
    pub(crate) fn batches_due(self: &Arc<Self>) {
        let away = || self.away.load(std::sync::atomic::Ordering::SeqCst);
        if self.batches.lock().expect("batches").is_empty() || self.last().is_err() || away() {
            return;
        }
        self.beside("batches", |me| {
            let list = std::mem::take(&mut *me.batches.lock().expect("batches"));
            for (id, sealed) in list {
                let done = me
                    .read_keys(|k| k.journal_key())
                    .and_then(|key| Journal::unseal::<Batch>(&key, &sealed))
                    .and_then(|b| me.run_batch(id, &b, true));
                if let Err(e) = done {
                    eprintln!("an upload that was cut short does not go on: {e}");
                    if me.last().is_err() || e == crate::held::AWAY {
                        me.batches.lock().expect("batches").push((id, sealed));
                    } else {
                        let _ = me.journal().end_batch(id);
                    }
                }
            }
        });
    }

    /// `again` after a restart: nobody is there to choose, so that a taken
    /// name becomes a job that waits.
    fn run_batch(&self, id: i64, batch: &Batch, again: bool) -> Result<Value, String> {
        let mut walk = Walk::default();
        for source in &batch.sources {
            walk.add(source);
        }
        let top = Id::parse_hex(&batch.folder).map_err(|e| e.message)?;
        let live = |s: &Session| {
            let n = s.catalog.nodes.get(&top);
            if n.is_some_and(|n| n.kind == NodeKind::Folder && !n.purged)
                && !s.catalog.in_trash(top)
            {
                Ok(())
            } else {
                Err("the folder is no longer in the vault".to_string())
            }
        };
        let decide = |s: &Session| {
            live(s)?;
            let p = plan(s, &walk, top, batch.collision);
            if p.asked.is_empty() || again {
                return Ok(p);
            }
            let more = match p.asked.len() - 1 {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            Err(format!(
                "{COLLISION}{}{more} in {} already; choose a new version, to keep both, or to skip",
                p.asked[0],
                s.catalog.display_path(top)
            ))
        };
        let mut p = decide(&*self.last()?)?;
        let folders = p.create.len();
        if folders > 0 {
            p = self.owner_session(|s, _| {
                let mut p = decide(s)?;
                let ops = std::mem::take(&mut p.create);
                for part in ops.chunks(FOLDERS) {
                    s.commit(part.to_vec(), &[]).map_err(|e| e.message)?;
                }
                Ok(p)
            })?;
        }
        self.fault("after-folders");
        let key = self.read_keys(|k| k.journal_key())?;
        let bytes: u64 = p.files.iter().map(|f| f.3.size).sum();
        let list: Vec<(Vec<u8>, u64)> = {
            let s = self.last()?;
            p.files
                .into_iter()
                .map(|(source, folder, name, fingerprint, collision)| {
                    let meta = Meta {
                        source: source.display().to_string(),
                        dest: s.catalog.display_path(folder),
                        name,
                        fingerprint,
                        revision: 0,
                        folder: Some(folder.hex()),
                        collision,
                        started: Some(s.head().0),
                    };
                    (Journal::seal(&key, &meta), fingerprint.size)
                })
                .collect()
        };
        if self.is_locked() {
            return Err(LOCKED.into());
        }
        let jobs = self.journal().add_uploads(&list, Some(id))?;
        self.wake();
        walk.skipped.append(&mut p.skipped);
        Ok(json!({ "jobs": jobs, "folders": folders, "bytes": bytes,
                   "skipped": walk.skipped.iter().map(|(path, why)| {
                       json!({ "path": path.display().to_string(), "reason": why })
                   }).collect::<Vec<_>>() }))
    }
}
