//! Uploads of files and whole folders. The daemon walks the folders itself,
//! so that a closed window or terminal leaves nothing half done: the request
//! is in the journal until its jobs are, and goes on after a restart.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
/// What the request says that the person stopped.
pub(crate) const STOPPED: &str = "the upload was stopped";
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

/// How far the reading of the sources is, for the window that asked. It
/// can stop it until the files are in the queue.
#[derive(Default)]
pub(crate) struct Gather {
    files: AtomicU64,
    folders: AtomicU64,
    stopped: AtomicBool,
}

impl Gather {
    fn go_on(&self) -> Result<(), String> {
        match self.stopped.load(Ordering::SeqCst) {
            true => Err(STOPPED.into()),
            false => Ok(()),
        }
    }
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
    fn add(&mut self, source: &Path, gather: &Gather) -> Result<(), String> {
        let mut open = vec![(source.to_path_buf(), None)];
        while let Some((path, parent)) = open.pop() {
            gather.go_on()?;
            if let Err(why) = self.one(&path, parent, &mut open) {
                self.skipped.push((path, why));
            }
            let count = |n: usize| n as u64;
            gather
                .files
                .store(count(self.files.len()), Ordering::SeqCst);
            gather
                .folders
                .store(count(self.folders.len()), Ordering::SeqCst);
        }
        Ok(())
    }

    /// Adds what a folder holds, without the folder.
    pub(crate) fn inside(&mut self, folder: &Path, gather: &Gather) -> Result<(), String> {
        for path in below(folder).map_err(|e| format!("{}: {e}", folder.display()))? {
            self.add(&path, gather)?;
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
            return Err(LINK.into());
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

/// A file whose name is taken, for the person to decide about.
struct Open {
    path: PathBuf,
    folder: Id,
    /// What is there, by its name and kind.
    there: (Id, Vec<u8>, NodeKind),
    /// The names are equal, and not only alike.
    same: bool,
    print: Fingerprint,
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
    /// What stands there with a name that only looks like this one.
    alike: Vec<String>,
}

/// What an upload does to the vault, decided on one state of it.
#[derive(Default)]
struct Plan {
    create: Vec<Operation>,
    files: Vec<Upload>,
    skipped: Vec<(PathBuf, String)>,
    /// Files with a name that is taken, when the person is to decide.
    asked: Vec<String>,
    /// The same files, for a window that asks about each.
    open: Vec<Open>,
}

fn plan(s: &Session, walk: &Walk, top: Id, rule: Collision, each: bool) -> Plan {
    /// By collision key: more than one when names only look alike.
    type Names = HashMap<String, Vec<(Vec<u8>, Option<Id>, NodeKind)>>;
    let mut known: HashMap<Id, Names> = HashMap::new();
    let there = |folder: Id| -> Names {
        let mut all = Names::new();
        for (key, name, id, kind) in siblings(s, folder) {
            all.entry(key).or_default().push((name, Some(id), kind));
        }
        all
    };
    // Names of one source folder that only look alike are different files
    // there, and so they are in the vault.
    let mut together: HashMap<&Path, HashSet<&[u8]>> = HashMap::new();
    let folders = walk.folders.iter().map(|f| (&f.1, &f.3));
    for (name, path) in folders.chain(walk.files.iter().map(|f| (&f.1, &f.2))) {
        let from = path.parent().unwrap_or(path);
        together.entry(from).or_default().insert(name.as_bytes());
    }
    // What is in the way of a name: the same one, or else one that looks
    // like it and does not come from the same folder.
    let taken = |names: &Names, name: &str, path: &Path| {
        let have = names.get(&names::collision_key(name))?;
        let friends = &together[path.parent().unwrap_or(path)];
        let same = have.iter().find(|x| x.0 == name.as_bytes());
        same.or_else(|| have.iter().find(|x| !friends.contains(&x.0[..])))
            .cloned()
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
        let id = match taken(names, name, path) {
            Some((n, Some(id), NodeKind::Folder)) if n == name.as_bytes() => Some(id),
            Some((n, ..)) => {
                let why = if n == name.as_bytes() {
                    "a file has this name there".into()
                } else {
                    alike(&n)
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
                let one = (name.clone().into(), Some(id), NodeKind::Folder);
                names.entry(key).or_default().push(one);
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
        let found = taken(names, name, path);
        let mut name = name.clone();
        let mut later = rule.queued();
        if let (true, Collision::Ask, Some((n, Some(id), kind))) = (each, rule, &found) {
            p.open.push(Open {
                path: path.clone(),
                folder: parent,
                there: (*id, n.clone(), *kind),
                same: n == name.as_bytes(),
                print: *print,
            });
            continue;
        }
        let mut was = None;
        match &found {
            None => {}
            // Names that differ stay as they are.
            Some((n, Some(_), _)) if rule == Collision::KeepBoth && n != name.as_bytes() => {}
            Some((n, Some(_), NodeKind::Folder))
                if rule == Collision::KeepBoth && n == name.as_bytes() =>
            {
                name = numbered(&name, &names.keys().cloned().collect());
            }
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
        let there = names.entry(names::collision_key(&name)).or_default();
        // Those that come later as well: the jobs end in any order.
        let key = names::collision_key(&name);
        let friends = together[path.parent().unwrap_or(path)].iter().copied();
        let friends = friends.filter(|n| names::collision_key(&String::from_utf8_lossy(n)) == key);
        let alike: HashSet<&[u8]> = there
            .iter()
            .map(|x| &x.0[..])
            .chain(friends)
            .filter(|n| *n != name.as_bytes())
            .collect();
        let alike = alike
            .into_iter()
            .map(|n| String::from_utf8_lossy(n).into_owned())
            .collect();
        there.push((name.clone().into(), None, NodeKind::File));
        p.files.push(Upload {
            source: path.clone(),
            folder: parent,
            name,
            print: *print,
            rule: later,
            was,
            alike,
        });
    }
    p
}

/// Whether the vault holds this file as it is now. The same size and time
/// are enough, as for every copy program; after another time the content
/// decides, which is read here and not sent.
fn same(s: &Session, id: Id, source: &Path, print: &Fingerprint) -> bool {
    let Some(v) = s.catalog.nodes.get(&id).and_then(|n| n.current_version()) else {
        return false;
    };
    let Ok((secret, _)) = version_secret(s, &v.manifest_digest, v.revision) else {
        return false;
    };
    if secret.size != print.size {
        return false;
    }
    if same_time(secret.mtime_ns, print.mtime_ns) {
        return true;
    }
    let digest = digest_of(source);
    digest.is_ok_and(|d| d == secret.file_digest)
        && Fingerprint::of(source).is_ok_and(|now| now == *print)
}

/// What stays behind, and why.
pub(crate) fn left_out(list: &[(PathBuf, String)]) -> Value {
    let one = |(path, why): &(PathBuf, String)| json!({ "path": path.display().to_string(), "reason": why });
    list.iter().map(one).collect()
}

/// Why a link is left out.
pub(crate) const LINK: &str = "it is a link, which is not followed";

/// What a person chose, in the real path of its folder. A link stays the
/// link that it is, so that it is left out and not followed.
pub(crate) fn chosen(path: &Path) -> Result<PathBuf, String> {
    let kind = fs::symlink_metadata(path);
    let link = kind.is_ok_and(|m| m.file_type().is_symlink());
    let real = match (path.parent(), path.file_name()) {
        (Some(folder), Some(name)) if link => {
            drive_system::place::real(folder).map(|f| f.join(name))
        }
        _ => drive_system::place::real(path),
    };
    real.map_err(|e| format!("{}: {e}", path.display()))
}

/// A folder of this computer by its real path.
pub(crate) fn folder_here(path: &Path) -> Result<PathBuf, String> {
    let real = drive_system::place::real(path).map_err(|e| format!("{}: {e}", path.display()))?;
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
    ///
    /// With `each` a taken name holds up only its own file: the answer names
    /// those under `asked`, and counts the ones that the vault has as they
    /// are. `watch` is a name of the caller for [`Self::upload_progress`].
    pub fn upload_all(
        &self,
        sources: &[PathBuf],
        dest: &str,
        collision: Collision,
        each: bool,
        watch: Option<&str>,
    ) -> Result<Value, String> {
        let gather = Arc::new(Gather::default());
        let Some(name) = watch else {
            return self.take_all(sources, dest, collision, each, &gather);
        };
        let all = || self.gathering.lock().expect("gathering");
        all().insert(name.into(), gather.clone());
        let done = self.take_all(sources, dest, collision, each, &gather);
        all().remove(name);
        done
    }

    /// How many files and folders the request `watch` found so far. With
    /// `stop` it ends, unless its files are in the queue already.
    pub fn upload_progress(&self, watch: &str, stop: bool) -> Result<Value, String> {
        let all = self.gathering.lock().expect("gathering");
        let Some(g) = all.get(watch) else {
            return Ok(json!({ "over": true }));
        };
        if stop {
            g.stopped.store(true, Ordering::SeqCst);
        }
        Ok(
            json!({ "files": g.files.load(Ordering::SeqCst), "folders": g.folders.load(Ordering::SeqCst) }),
        )
    }

    fn take_all(
        &self,
        sources: &[PathBuf],
        dest: &str,
        collision: Collision,
        each: bool,
        gather: &Gather,
    ) -> Result<Value, String> {
        if sources.is_empty() {
            return Err("name the files and folders to upload".into());
        }
        let sources = sources
            .iter()
            .map(|p| chosen(p))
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
        self.start_batch(&batch, each, gather)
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
        self.start_batch(
            &Batch {
                sources: vec![source],
                folder,
                collision: Collision::Changed,
                contents: true,
            },
            false,
            &Gather::default(),
        )
    }

    fn dry_run(&self, s: &Session, source: &Path, folder: Option<Id>) -> Result<Value, String> {
        const LISTED: usize = 1000;
        let mut walk = Walk::default();
        walk.inside(source, &Gather::default())?;
        // A folder that is not there yet is an empty one.
        let top = folder.unwrap_or_else(Id::random);
        let mut p = plan(s, &walk, top, Collision::Changed, false);
        let (mut list, mut new, mut changed, mut bytes) = (Vec::new(), 0, 0, 0);
        let all = p.files.len();
        for f in &p.files {
            if self.is_locked() {
                return Err(LOCKED.into());
            }
            if f.was.is_some_and(|id| same(s, id, &f.source, &f.print)) {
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

    fn start_batch(&self, batch: &Batch, each: bool, gather: &Gather) -> Result<Value, String> {
        let key = self.read_keys(|k| k.journal_key())?;
        let id = self.journal().add_batch(&Journal::seal(&key, batch))?;
        let done = self.run_batch(id, batch, false, each, gather);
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
                    .and_then(|b| me.run_batch(id, &b, true, false, &Gather::default()));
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
    fn run_batch(
        &self,
        id: i64,
        batch: &Batch,
        again: bool,
        each: bool,
        gather: &Gather,
    ) -> Result<Value, String> {
        let mut walk = Walk::default();
        for source in &batch.sources {
            match batch.contents {
                true => walk.inside(source, gather)?,
                false => walk.add(source, gather)?,
            }
        }
        if walk.files.len() >= 1000 {
            self.fault("after-walk");
            gather.go_on()?;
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
            let p = plan(s, &walk, top, batch.collision, each);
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
        if !again {
            self.has_room(&p)?;
        }
        let folders = p.create.len();
        if folders > 0 {
            p = self.owner_session(|s, _| {
                let mut p = decide(s)?;
                let ops = std::mem::take(&mut p.create);
                for part in ops.chunks(FOLDERS) {
                    gather.go_on()?;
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
                if !queued && !f.was.is_some_and(|id| same(&s, id, &f.source, &f.print)) {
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
                        started: Some(s.head().0),
                        beside: None,
                        alike: f.alike,
                        mapped: None,
                        moved_from: None,
                        origin: None,
                    };
                    (Journal::seal(&key, &meta), f.print.size)
                })
                .collect()
        };
        if self.is_locked() {
            return Err(LOCKED.into());
        }
        let (asked, alike) = self.open_ones(&p.open, gather)?;
        unchanged += alike;
        gather.go_on()?;
        let jobs = self.journal().add_uploads(&list, Some(id))?;
        self.wake();
        walk.skipped.append(&mut p.skipped);
        Ok(json!({ "jobs": jobs, "folders": folders, "bytes": bytes,
                   "asked": asked, "unchanged": unchanged,
                   "skipped": left_out(&walk.skipped) }))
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

    /// Refuses files that need more than the vault has free, before
    /// anything is sent. The service counts what is stored and reserved; an
    /// upload reserves its room only when it starts.
    fn has_room(&self, p: &Plan) -> Result<(), String> {
        // What may be the same as in the vault may need nothing.
        let new: Vec<&Upload> = p.files.iter().filter(|f| f.was.is_none()).collect();
        let bytes: u64 = new.iter().map(|f| f.print.size).sum();
        if bytes == 0 || self.away.load(Ordering::SeqCst) {
            return Ok(());
        }
        let usage = (self.last()).and_then(|s| Ok((self.device_remote()?, s.state.vault())));
        let Some(usage) = usage.ok().and_then(|(r, v)| r.usage(v).ok()) else {
            // The service says it again when an upload starts.
            return Ok(());
        };
        let queued: u64 = {
            let j = self.journal();
            j.in_states(&["queued"])?
                .into_iter()
                .filter_map(|id| j.job(id).ok().flatten())
                .filter(|j| j.direction == "upload")
                .map(|j| j.size)
                .sum()
        };
        let taken = usage.used_bytes + usage.reserved_bytes + queued;
        let free = usage.quota_bytes.saturating_sub(taken);
        if bytes <= free {
            return Ok(());
        }
        let what = match &new[..] {
            [one] => format!("{} needs", one.name),
            all => format!("{} files need", all.len()),
        };
        Err(format!(
            "nothing was uploaded: {what} {}, and the vault has {} free",
            crate::text::size(bytes),
            crate::text::size(free)
        ))
    }

    /// The files with a taken name, each with what is there. One that the
    /// vault holds as it is now is only counted.
    fn open_ones(&self, open: &[Open], gather: &Gather) -> Result<(Vec<Value>, usize), String> {
        if open.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let ids: Vec<String> = open.iter().map(|o| o.there.0.hex()).collect();
        let facts = self.view("facts", &json!({ "ids": ids }))?;
        let mut asked = Vec::new();
        let mut unchanged = 0;
        let s = self.last()?;
        for (o, id) in open.iter().zip(ids) {
            let (size, time) = (&facts[&id]["size"], &facts[&id]["mtimeMs"]);
            let ms = o.print.mtime_ns / 1_000_000;
            gather.go_on()?;
            if o.same && same(&s, o.there.0, &o.path, &o.print) {
                unchanged += 1;
                continue;
            }
            asked.push(json!({
                "path": o.path.display().to_string(), "folder": o.folder.hex(), "same": o.same,
                "size": o.print.size, "mtimeMs": ms,
                "existing": {
                    "name": String::from_utf8_lossy(&o.there.1),
                    "folder": o.there.2 == NodeKind::Folder,
                    "size": size, "mtimeMs": time,
                },
            }));
        }
        Ok((asked, unchanged))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_walk_counts_what_it_finds_and_ends_when_it_is_stopped() {
        let dir = std::env::temp_dir().join(format!("drive-walk-{}", std::process::id()));
        let inner = dir.join("photos/one");
        fs::create_dir_all(&inner).unwrap();
        for n in 0..20 {
            fs::write(inner.join(format!("{n}.jpg")), b"x").unwrap();
        }
        let gather = Gather::default();
        let mut walk = Walk::default();
        walk.add(&dir.join("photos"), &gather).unwrap();
        assert_eq!(gather.files.load(Ordering::SeqCst), 20);
        assert_eq!(gather.folders.load(Ordering::SeqCst), 2);
        gather.stopped.store(true, Ordering::SeqCst);
        let mut walk = Walk::default();
        let stopped = walk.add(&dir.join("photos"), &gather);
        assert_eq!(stopped.unwrap_err(), STOPPED);
        assert!(walk.files.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }
}
