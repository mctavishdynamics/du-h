//! Uploads of files and whole folders. The daemon walks the folders itself,
//! so that a closed window or terminal leaves nothing half done: the request
//! is in the journal until its jobs are, and goes on after a restart.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use drive_archive::catalog::NodeKind;
use drive_archive::model::{OpKind, Operation};
use drive_archive::{names, Digest, Id};
use drive_client::view::{numbered, siblings};
use drive_client::{Session, SourceHasher};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::daemon::{version_secret, Daemon};
use crate::held::LOCKED;
use crate::journal::{Fingerprint, Journal, Meta, RESUMABLE};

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
    /// A new version, but only of a file that differs from the vault's.
    Changed,
}

impl Collision {
    pub fn parse(v: &Value) -> Result<Self, String> {
        match v.as_str() {
            None => Ok(Self::Version),
            Some(_) => serde_json::from_value(v.clone())
                .map_err(|_| "a collision is ask, version, keepBoth, skip or changed".into()),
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
    /// What the sources hold goes into the folder, and not they themselves.
    #[serde(default)]
    contents: bool,
}

/// A local tree: each folder and file names its parent among the folders.
#[derive(Default)]
pub(crate) struct Walk {
    pub folders: Vec<(Option<usize>, String, i64, PathBuf)>,
    pub files: Vec<(Option<usize>, String, PathBuf, Fingerprint)>,
    pub skipped: Vec<(PathBuf, String)>,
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

    /// Adds what a folder holds, without the folder.
    pub(crate) fn inside(&mut self, folder: &Path) -> Result<(), String> {
        for path in below(folder).map_err(|e| format!("{}: {e}", folder.display()))? {
            self.add(&path);
        }
        Ok(())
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
            let below = below(path).map_err(|e| e.to_string())?;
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

/// The entries of a folder in the order of their names.
fn below(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut all = fs::read_dir(folder)?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()?;
    all.sort();
    Ok(all)
}

/// The digest of a local file.
pub(crate) fn digest_of(path: &Path) -> std::io::Result<Digest> {
    let mut file = fs::File::open(path)?;
    let mut hasher = SourceHasher::new(u64::MAX);
    let mut part = vec![0; 1 << 20];
    loop {
        match file.read(&mut part)? {
            0 => return Ok(hasher.finish().file_digest),
            n => hasher.update(&part[..n]),
        }
    }
}

/// A browser knows only the milliseconds of a time.
pub(crate) fn same_time(vault: i64, here: i64) -> bool {
    vault == here || (vault % 1_000_000 == 0 && vault == here - here.rem_euclid(1_000_000))
}

/// A file to upload.
struct Upload {
    source: PathBuf,
    /// Its folder in the vault, and its name there.
    folder: Id,
    name: String,
    print: Fingerprint,
    rule: Collision,
    /// The file that it may be the same as.
    was: Option<Id>,
}

/// What an upload does to the vault, decided on one state of it.
#[derive(Default)]
struct Plan {
    create: Vec<Operation>,
    files: Vec<Upload>,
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
        let mut was = None;
        match names.get(&key) {
            None => {}
            Some((n, id, NodeKind::File)) if n == name.as_bytes() => match rule {
                Collision::Version => {}
                Collision::Changed => {
                    was = *id;
                    later = Collision::Version;
                }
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
        p.files.push(Upload {
            source: path.clone(),
            folder: parent,
            name,
            print: *print,
            rule: later,
            was,
        });
    }
    p
}

/// Whether the vault holds this file as it is now. The same size and time
/// are enough, as for every copy program; after another time the content
/// decides, which is read here and not sent.
fn same(s: &Session, id: Id, f: &Upload) -> bool {
    let Some(v) = s.catalog.nodes.get(&id).and_then(|n| n.current_version()) else {
        return false;
    };
    let Ok((secret, _)) = version_secret(s, &v.manifest_digest, v.revision) else {
        return false;
    };
    if secret.size != f.print.size {
        return false;
    }
    if same_time(secret.mtime_ns, f.print.mtime_ns) {
        return true;
    }
    let digest = digest_of(&f.source);
    digest.is_ok_and(|d| d == secret.file_digest)
        && Fingerprint::of(&f.source).is_ok_and(|now| now == f.print)
}

/// What stays behind, and why.
pub(crate) fn left_out(list: &[(PathBuf, String)]) -> Value {
    let one = |(path, why): &(PathBuf, String)| json!({ "path": path.display().to_string(), "reason": why });
    list.iter().map(one).collect()
}

/// A folder of this computer by its real path.
pub(crate) fn folder_here(path: &Path) -> Result<PathBuf, String> {
    let real = fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    match real.is_dir() {
        true => Ok(real),
        false => Err(format!("{} is not a folder", path.display())),
    }
}

/// What tells whether a source is on its way already.
type Coming = (String, String, u64, i64);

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
            contents: false,
        };
        self.start_batch(&batch)
    }

    /// Brings what a local folder holds into a vault folder, which is made
    /// when it is missing: only what is new or changed. A dry run says what
    /// that would do, and changes nothing.
    pub fn import(&self, source: &Path, dest: &str, dry: bool) -> Result<Value, String> {
        let source = folder_here(source)?;
        let s = self.finding(dest)?;
        let folder = match s.resolve(dest) {
            Ok(id) if s.catalog.nodes[&id].kind == NodeKind::File => {
                return Err(format!("{dest} is a file, not a folder"))
            }
            Ok(id) => Some(id),
            Err(_) => None,
        };
        if dry {
            return self.dry_run(&s, &source, folder);
        }
        let folder = match folder {
            Some(id) => id.hex(),
            None => {
                let path: Vec<&str> = dest.split('/').filter(|n| !n.is_empty()).collect();
                let made = self.view("newFolders", &json!({ "id": "", "paths": [path] }))?;
                let made = &made["folders"][0];
                let why = || format!("{dest}: {}", made["reason"].as_str().unwrap_or("no folder"));
                made["id"].as_str().ok_or_else(why)?.to_string()
            }
        };
        self.start_batch(&Batch {
            sources: vec![source],
            folder,
            collision: Collision::Changed,
            contents: true,
        })
    }

    fn dry_run(&self, s: &Session, source: &Path, folder: Option<Id>) -> Result<Value, String> {
        const LISTED: usize = 1000;
        let mut walk = Walk::default();
        walk.inside(source)?;
        // A folder that is not there yet is an empty one.
        let top = folder.unwrap_or_else(Id::random);
        let mut p = plan(s, &walk, top, Collision::Changed);
        let (mut list, mut new, mut changed, mut bytes) = (Vec::new(), 0, 0, 0);
        let all = p.files.len();
        for f in &p.files {
            if self.is_locked() {
                return Err(LOCKED.into());
            }
            if f.was.is_some_and(|id| same(s, id, f)) {
                continue;
            }
            *(if f.was.is_some() {
                &mut changed
            } else {
                &mut new
            }) += 1;
            bytes += f.print.size;
            if list.len() < LISTED {
                let path = f.source.strip_prefix(source).unwrap_or(&f.source);
                list.push(
                    json!({ "path": path.display().to_string(), "size": f.print.size,
                                  "what": if f.was.is_some() { "changed" } else { "new" } }),
                );
            }
        }
        walk.skipped.append(&mut p.skipped);
        Ok(
            json!({ "dryRun": true, "folders": p.create.len(), "new": new, "changed": changed,
                   "unchanged": all - new - changed, "bytes": bytes, "files": list,
                   "skipped": left_out(&walk.skipped) }),
        )
    }

    fn start_batch(&self, batch: &Batch) -> Result<Value, String> {
        let key = self.read_keys(|k| k.journal_key())?;
        let id = self.journal().add_batch(&Journal::seal(&key, batch))?;
        let done = self.run_batch(id, batch, false);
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
            match batch.contents {
                true => walk.inside(source)?,
                false => walk.add(source),
            }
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
                "{COLLISION}{}{more} {} in the vault already",
                p.asked[0],
                if p.asked.len() > 1 { "are" } else { "is" }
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
        let mut unchanged = 0;
        if batch.collision == Collision::Changed {
            let s = self.last()?;
            let coming = self.coming();
            let all = p.files.len();
            for f in std::mem::take(&mut p.files) {
                if self.is_locked() {
                    return Err(LOCKED.into());
                }
                let queued = coming.contains(&(
                    f.source.display().to_string(),
                    f.folder.hex(),
                    f.print.size,
                    f.print.mtime_ns,
                ));
                if !queued && !f.was.is_some_and(|id| same(&s, id, &f)) {
                    p.files.push(f);
                }
            }
            unchanged = all - p.files.len();
        }
        let key = self.read_keys(|k| k.journal_key())?;
        let bytes: u64 = p.files.iter().map(|f| f.print.size).sum();
        let list: Vec<(Vec<u8>, u64)> = {
            let s = self.last()?;
            p.files
                .into_iter()
                .map(|f| {
                    let meta = Meta {
                        source: f.source.display().to_string(),
                        dest: s.catalog.display_path(f.folder),
                        name: f.name,
                        fingerprint: f.print,
                        revision: 0,
                        folder: Some(f.folder.hex()),
                        collision: f.rule,
                    };
                    (Journal::seal(&key, &meta), f.print.size)
                })
                .collect()
        };
        if self.is_locked() {
            return Err(LOCKED.into());
        }
        let jobs = self.journal().add_uploads(&list, Some(id))?;
        self.wake();
        walk.skipped.append(&mut p.skipped);
        Ok(
            json!({ "jobs": jobs, "folders": folders, "bytes": bytes, "unchanged": unchanged,
                   "skipped": left_out(&walk.skipped) }),
        )
    }

    /// The uploads that are on their way: source, folder and state of the
    /// file. The same request again does not queue them twice.
    fn coming(&self) -> HashSet<Coming> {
        let mut going = RESUMABLE.to_vec();
        going.extend(["queued", "paused"]);
        let list = {
            let j = self.journal();
            let ids = j.in_states(&going).unwrap_or_default();
            ids.into_iter()
                .filter_map(|id| j.job(id).ok().flatten())
                .filter(|j| j.direction == "upload")
                .collect::<Vec<_>>()
        };
        list.iter()
            .filter_map(|j| self.meta(j).ok())
            .filter_map(|m| {
                let print = m.fingerprint;
                Some((
                    m.source.clone(),
                    m.folder.clone()?,
                    print.size,
                    print.mtime_ns,
                ))
            })
            .collect()
    }
}
