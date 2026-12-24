//! Restore writing: safe, resumable and never outside the output.
//!
//! Each file is written as a private partial file in its destination
//! folder, verified against its whole-file digest, synced, and linked to
//! its final name without replacing an existing entry. A journal in a
//! hidden folder of the output records finished entries and durable
//! segments, so that the same restore resumes after a power loss.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use drive_archive::archive::Archive;
use drive_archive::catalog::{Node, NodeKind, VersionEntry};
use drive_archive::{layout, Digest, Id};

use crate::destnames::{self, Assigned, CollisionPolicy, FolderNames, Probe};
use crate::outcome::{Outcome, Outcomes};
use crate::progress::Progress;
use crate::Opened;

pub const JOURNAL_DIR: &str = ".drive-restore";
const PARTIAL: &str = ".drive-partial-";
pub const NAME_MAP: &str = "restore-name-map.json";
pub const TRASH_FOLDER: &str = "Restored trash";
pub const SALVAGE_FOLDER: &str = "Unverified salvage";

#[derive(Clone, Debug)]
pub struct RestoreOptions {
    pub output: PathBuf,
    pub path: Option<String>,
    /// Restore only the version committed at this revision.
    pub version_revision: Option<u64>,
    pub current_only: bool,
    pub include_trash: bool,
    pub include_system: bool,
    pub collision: CollisionPolicy,
    pub windows_names: bool,
    pub salvage: bool,
    /// Start without enough free space.
    pub ignore_space: bool,
}

/// The counts of one restore.
#[derive(Default, Debug)]
pub struct RestoreReport {
    pub written_files: usize,
    pub written_bytes: u64,
    pub created_folders: usize,
    pub unchanged: usize,
    pub skipped: Vec<String>,
    pub mapped: Vec<MapEntry>,
    /// The paths that this run wrote or found done.
    pub written: BTreeSet<String>,
    pub salvaged: Vec<String>,
    /// Planned paths that the destination may refuse for their length.
    pub long_paths: Vec<String>,
    pub probe: Option<Probe>,
    /// Items of the trash that the selection holds and that were left out.
    pub trash_left: usize,
    /// The caller stopped it. The same restore goes on from there.
    pub stopped: bool,
}

/// Files, or versions that become files, and their bytes.
pub type Amount = (usize, u64);

/// Who follows a restore, and may stop it.
pub trait Watch {
    /// Before the first file: planned paths that the destination may refuse,
    /// because they have more than [`destnames::LONG_PATH`] characters.
    fn long_paths(&self, _paths: &[String]) {}
    /// Before the first file: what is still to write, and of what in all.
    fn begin(&self, _left: Amount, _all: Amount, _free: Option<u64>) {}
    /// The file that is written now.
    fn file(&self, _path: &str) {}
    /// So many bytes of it are written, also by an earlier run.
    fn part(&self, _written: u64) {}
    /// It is whole and has its name.
    fn done(&self, _bytes: u64) {}
    fn stopped(&self) -> bool {
        false
    }
}

/// The progress of the program on standard error.
struct OnTerminal(std::cell::RefCell<Progress>);

impl Watch for OnTerminal {
    fn long_paths(&self, paths: &[String]) {
        for p in paths {
            eprintln!(
                "warning: path longer than {} characters: {}",
                destnames::LONG_PATH,
                crate::shown(p)
            );
        }
    }

    fn begin(&self, left: Amount, _: Amount, free: Option<u64>) {
        let (files, bytes) = left;
        self.0.borrow_mut().total = Some(left);
        eprintln!(
            "restoring {files} files, {bytes} bytes; {}. Stopping is safe: the same command continues.",
            free.map_or("the free space is unknown".into(), |f| format!(
                "{f} bytes are free"
            ))
        );
    }

    fn file(&self, path: &str) {
        self.0.borrow_mut().show(path);
    }

    fn done(&self, bytes: u64) {
        self.0.borrow_mut().add(bytes);
    }
}

/// What a restore would write, found without writing anything.
#[derive(Default, Debug)]
pub struct Look {
    /// The files that it would write, one for each version.
    pub all: Amount,
    pub folders: usize,
    /// Those among the files that are the current version.
    pub current: usize,
    pub trash_left: usize,
}

impl RestoreReport {
    pub fn changes(&self) -> usize {
        self.written_files + self.created_folders + self.salvaged.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MapEntry {
    pub written_path: String,
    pub original_name: Vec<u8>,
    pub reason: String,
    pub original_location: Option<String>,
}

/// One planned entry.
#[derive(Clone)]
enum Item<'a> {
    Folder {
        node: &'a Node,
    },
    File {
        node: &'a Node,
        version: &'a VersionEntry,
        current: bool,
    },
}

impl Item<'_> {
    fn node(&self) -> &Node {
        match self {
            Item::Folder { node } | Item::File { node, .. } => node,
        }
    }

    fn journal_key(&self) -> String {
        match self {
            Item::Folder { node } => format!("dir:{}", node.id.hex()),
            Item::File { version, node, .. } => {
                format!("ver:{}:{}", node.id.hex(), version.version_id.hex())
            }
        }
    }

    /// The name before destination rules.
    fn wanted_name(&self) -> (String, Option<String>) {
        let name = self.node().name_text();
        match self {
            Item::File {
                current: false,
                version,
                ..
            } => {
                let (base, ext) = destnames::split_extension(&name);
                (
                    destnames::fit(base, &format!(" (rev {})", version.revision), ext),
                    Some(format!(
                        "retained version from revision {}",
                        version.revision
                    )),
                )
            }
            _ => (name, None),
        }
    }

    fn sort_key(&self) -> (Vec<u8>, u64, u8) {
        match self {
            Item::Folder { node } => (node.name.clone(), 0, 0),
            Item::File {
                node,
                version,
                current,
            } => (
                node.name.clone(),
                version.revision,
                if *current { 1 } else { 2 },
            ),
        }
    }
}

/// The journal of one output.
struct Journal {
    file: fs::File,
    done: HashMap<String, String>,
    segments: HashMap<String, (usize, u64)>,
}

impl Journal {
    fn open(output: &Path) -> std::io::Result<Self> {
        let dir = output.join(JOURNAL_DIR);
        ensure_plain_dir(&dir)?;
        let path = dir.join("journal");
        let mut done = HashMap::new();
        let mut segments = HashMap::new();
        if let Ok(text) = fs::read_to_string(&path) {
            for line in text.lines() {
                let mut parts = line.split(' ');
                match (parts.next(), parts.next(), parts.next(), parts.next()) {
                    (Some("done"), Some(key), Some(path), _) => {
                        if let Ok(p) = B64.decode(path) {
                            done.insert(key.to_string(), String::from_utf8_lossy(&p).into_owned());
                        }
                    }
                    (Some("seg"), Some(key), Some(index), Some(offset)) => {
                        if let (Ok(i), Ok(o)) = (index.parse(), offset.parse()) {
                            segments.insert(key.to_string(), (i, o));
                        }
                    }
                    _ => {}
                }
            }
        }
        let file = private_file().create(true).append(true).open(&path)?;
        Ok(Self {
            file,
            done,
            segments,
        })
    }

    fn append(&mut self, line: &str) -> std::io::Result<()> {
        writeln!(self.file, "{line}")?;
        self.file.sync_data()
    }

    fn mark_done(&mut self, key: &str, rel: &str) -> std::io::Result<()> {
        self.append(&format!("done {key} {}", B64.encode(rel.as_bytes())))?;
        self.done.insert(key.to_string(), rel.to_string());
        Ok(())
    }
}

/// Makes folders that only this user can look into, as the files in them.
fn private_dirs(recursive: bool) -> fs::DirBuilder {
    let mut b = fs::DirBuilder::new();
    b.recursive(recursive);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b
}

/// The same for a file.
fn private_file() -> fs::OpenOptions {
    let mut o = fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o
}

/// Creates a folder or accepts an existing plain folder. A symbolic link
/// or a file at the path is refused.
fn ensure_plain_dir(path: &Path) -> std::io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::other(format!(
            "{} is a symbolic link; the reader never follows one in the output",
            path.display()
        ))),
        Ok(meta) if meta.is_dir() => Ok(false),
        Ok(_) => Err(std::io::Error::other(format!(
            "{} exists and is not a folder",
            path.display()
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            private_dirs(false).create(path)?;
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

/// Writes a file and syncs it, replacing it through a rename.
pub fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", Id::random().hex()));
    {
        let mut f = private_file().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        if let Ok(d) = fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

/// A planned destination folder with its entries.
#[derive(Clone)]
struct PlannedFolder<'a> {
    /// The folder is inside a restored folder of the trash: what was in
    /// the trash before it comes along, at its place.
    in_trash: bool,
    /// The written relative path of the folder.
    rel: Vec<String>,
    entries: Vec<(Item<'a>, Option<String>)>,
}

/// The names of the reader itself at the output root.
fn reserved(opts: &RestoreOptions) -> Vec<&'static str> {
    let mut names = vec![JOURNAL_DIR, NAME_MAP, SALVAGE_FOLDER];
    if opts.include_trash {
        names.push(TRASH_FOLDER);
    }
    names
}

/// The node and the version that the options select, or why there is none.
fn select<'a>(o: &'a Opened, root: Id, opts: &RestoreOptions) -> Result<&'a Node, String> {
    let start = match &opts.path {
        Some(p) => o
            .catalog
            .lookup_with_trash(p)
            .ok_or_else(|| format!("{p} is not in the vault at revision {}", o.catalog.revision))?,
        None => root,
    };
    if o.catalog.in_trash(start) && !opts.include_trash {
        return Err(format!(
            "{} is in the trash; add --include-trash",
            o.catalog.display_path(start)
        ));
    }
    let start = &o.catalog.nodes[&start];
    if !opts.include_system && o.catalog.system_area().contains(&start.id) {
        return Err(format!(
            "{} is in the system area of the vault; add --include-system",
            o.catalog.display_path(start.id)
        ));
    }
    if let Some(revision) = opts.version_revision {
        if start.kind != NodeKind::File {
            // `begin` looks for the versions below a folder that was named.
            return match opts.path {
                Some(_) => Ok(start),
                None => Err("--version needs --path to name one file".into()),
            };
        }
        let have: Vec<u64> = start
            .versions
            .iter()
            .filter(|v| !v.purged)
            .map(|v| v.revision)
            .collect();
        if !have.contains(&revision) {
            return Err(format!(
                "{} has no version from revision {revision}; it has versions from revisions {}",
                o.catalog.display_path(start.id),
                have.iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    Ok(start)
}

/// The items that are themselves in the trash, outside other folders of the
/// trash, and came from the selected folder or below it. A selected entry of
/// the trash is itself the only one.
fn trash_of<'a>(o: &'a Opened, start: &'a Node, include_system: bool) -> Vec<&'a Node> {
    if o.catalog.in_trash(start.id) {
        return vec![start];
    }
    if start.kind != NodeKind::Folder {
        return Vec::new();
    }
    let system = o.catalog.system_area();
    o.catalog
        .nodes
        .values()
        .filter(|n| {
            n.trashed.as_ref().is_some_and(|t| {
                !n.purged
                    && !o.catalog.in_trash(n.parent)
                    && (include_system || !system.contains(&n.id))
                    && o.catalog.is_ancestor_or_self(start.id, t.original_parent)
            })
        })
        .map(|n| &**n)
        .collect()
}

/// The first planned folders; the folders inside them follow while they are
/// written.
fn first_plan<'a>(
    o: &'a Opened,
    walk: &Walk<'a>,
    start: &'a Node,
    trash: &[&'a Node],
    opts: &RestoreOptions,
    report: &mut RestoreReport,
    out: &mut Outcomes,
) -> Vec<PlannedFolder<'a>> {
    let mut plan: Vec<PlannedFolder> = Vec::new();
    if Some(start.id) == o.catalog.root {
        walk.collect(o, start.id, Vec::new(), opts, false, &mut plan, report, out);
    } else if !o.catalog.in_trash(start.id) {
        // One path is written at the output root under its own name.
        let mut entries = Vec::new();
        walk.push(o, start, opts, &mut entries, report, out);
        plan.push(PlannedFolder {
            in_trash: false,
            rel: Vec::new(),
            entries,
        });
    }
    if opts.include_trash && !trash.is_empty() {
        let mut entries = Vec::new();
        for n in trash {
            let from = n.trashed.as_ref().map_or(n.parent, |t| t.original_parent);
            let origin = format!(
                "{}/{}",
                o.catalog.display_path(from).trim_end_matches('/'),
                n.name_text()
            );
            let before = entries.len();
            walk.push(o, n, opts, &mut entries, report, out);
            for (_, o) in &mut entries[before..] {
                *o = Some(origin.clone());
            }
        }
        plan.push(PlannedFolder {
            in_trash: true,
            rel: vec![TRASH_FOLDER.to_string()],
            entries,
        });
    }
    plan
}

/// The files and bytes that a restore still has to write.
fn measure<'a>(
    o: &'a Opened,
    walk: &Walk<'a>,
    mut plan: Vec<PlannedFolder<'a>>,
    opts: &RestoreOptions,
    journal: &Journal,
) -> (Amount, Amount) {
    let (mut left, mut all): (Amount, Amount) = ((0, 0), (0, 0));
    let (mut r, mut u) = (RestoreReport::default(), Outcomes::default());
    while let Some(folder) = plan.pop() {
        for (item, _) in folder.entries {
            match &item {
                Item::Folder { node } => walk.collect(
                    o,
                    node.id,
                    Vec::new(),
                    opts,
                    folder.in_trash,
                    &mut plan,
                    &mut r,
                    &mut u,
                ),
                Item::File { version, .. } => {
                    let done = journal
                        .done
                        .get(&item.journal_key())
                        .is_some_and(|rel| fs::symlink_metadata(opts.output.join(rel)).is_ok());
                    let size = crate::manifest_secret(o, version).map_or(0, |s| s.size);
                    all = (all.0 + 1, all.1 + size);
                    if !done {
                        left = (left.0 + 1, left.1 + size);
                    }
                }
            }
        }
    }
    (left, all)
}

/// The bytes that this user can still write below `path`.
#[cfg(unix)]
pub fn free_space(path: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(path).ok()?;
    s.f_bavail.checked_mul(s.f_frsize)
}

#[cfg(not(unix))]
pub fn free_space(_: &Path) -> Option<u64> {
    None
}

/// What a restore begins with: the selected node and the items of the trash
/// that belong to it.
fn begin<'a>(o: &'a Opened, opts: &RestoreOptions) -> Result<(&'a Node, Vec<&'a Node>), Outcomes> {
    let mut out = Outcomes::default();
    if o.history.unresolved_fork {
        out.add(
            Outcome::ConflictingHistories,
            "restore stops at a fork; select a branch with --branch",
        );
        return Err(out);
    }
    if o.history.branch_unknown {
        return Err(out);
    }
    let Some(root) = o.catalog.root else {
        out.add(Outcome::MissingRevision, "no catalog to restore");
        return Err(out);
    };
    // A wrong selection creates nothing in the output.
    let start = select(o, root, opts).map_err(|e| {
        out.add(Outcome::Usage, e);
        std::mem::take(&mut out)
    })?;
    let trash = trash_of(o, start, opts.include_system);
    if let Some(revision) = opts.version_revision {
        let system = o.catalog.system_area();
        let below = |top: &Node, n: &Node| o.catalog.is_ancestor_or_self(top.id, n.id);
        let selected = |n: &Node| {
            (opts.include_system || !system.contains(&n.id))
                && if o.catalog.in_trash(n.id) {
                    opts.include_trash && trash.iter().any(|t| below(t, n))
                } else {
                    below(start, n)
                }
        };
        let any = o.catalog.nodes.values().any(|n| {
            n.versions
                .iter()
                .any(|v| v.revision == revision && !v.purged)
                && selected(n)
        });
        if !any {
            out.add(
                Outcome::Usage,
                format!(
                    "nothing in {} has a version from revision {revision}",
                    o.catalog.display_path(start.id)
                ),
            );
            return Err(out);
        }
    }
    Ok((start, trash))
}

/// Says what a restore would write, and which files cannot be whole: those
/// whose manifest does not open, and those with an object that no source
/// lists. No object is read.
pub fn look(o: &Opened, opts: &RestoreOptions) -> (Look, Outcomes) {
    let (mut look, mut report) = (Look::default(), RestoreReport::default());
    let (start, trash) = match begin(o, opts) {
        Ok(x) => x,
        Err(out) => return (look, out),
    };
    let mut out = Outcomes::default();
    if !opts.include_trash {
        look.trash_left = trash.len();
    }
    // With a source that cannot list, nothing is said about the objects.
    let vault = o.archive.bootstrap.vault_id;
    let sample = layout::object_key(&vault, &vault);
    let folder = sample.rsplit_once('/').map_or("", |(f, _)| f);
    let mut listed: Option<HashSet<String>> = Some(HashSet::new());
    for source in &o.archive.sources {
        match (source.list(&format!("{folder}/")), &mut listed) {
            (Ok(keys), Some(all)) => all.extend(keys),
            (Err(e), _) => {
                out.add(Outcome::InsufficientAccess, e.message);
                listed = None;
            }
            _ => {}
        }
    }
    let walk = Walk {
        index: o.catalog.child_index(),
    };
    let mut plan = first_plan(o, &walk, start, &trash, opts, &mut report, &mut out);
    while let Some(folder) = plan.pop() {
        for (item, _) in folder.entries {
            let (node, version) = match &item {
                Item::Folder { node } => {
                    look.folders += 1;
                    walk.collect(
                        o,
                        node.id,
                        Vec::new(),
                        opts,
                        folder.in_trash,
                        &mut plan,
                        &mut report,
                        &mut out,
                    );
                    continue;
                }
                Item::File {
                    node,
                    version,
                    current,
                } => {
                    look.current += usize::from(*current);
                    (node, version)
                }
            };
            look.all.0 += 1;
            let label = format!(
                "{} (revision {})",
                o.catalog.display_path(node.id),
                version.revision
            );
            match crate::manifest_secret(o, version) {
                Ok(s) => look.all.1 += s.size,
                Err(e) => {
                    out.add(
                        crate::kind_outcome(e.kind),
                        format!("{label}: {}", e.message),
                    );
                    continue;
                }
            }
            let segments = o.archive.version_manifest(version, &o.history);
            let segments = segments.map_or(&[][..], |m| &m.manifest.segments);
            let gone = segments.iter().enumerate().find(|(_, s)| {
                let key = layout::object_key(&vault, &s.object_id);
                listed.as_ref().is_some_and(|all| !all.contains(&key))
            });
            if let Some((i, s)) = gone {
                out.add(
                    Outcome::MissingObjects,
                    format!(
                        "{label}: segment {i}: object {} is in no source",
                        s.object_id
                    ),
                );
            }
        }
    }
    (look, out)
}

pub fn restore(o: &Opened, opts: &RestoreOptions) -> (RestoreReport, Outcomes) {
    let progress = OnTerminal(std::cell::RefCell::new(Progress::new("restored")));
    restore_watched(o, opts, &progress)
}

/// The same for a caller that shows the progress itself.
pub fn restore_watched(
    o: &Opened,
    opts: &RestoreOptions,
    watch: &dyn Watch,
) -> (RestoreReport, Outcomes) {
    let mut report = RestoreReport::default();
    let (start, trash) = match begin(o, opts) {
        Ok(x) => x,
        Err(out) => return (report, out),
    };
    let mut out = Outcomes::default();
    if !opts.include_trash {
        report.trash_left = trash.len();
    }
    if let Err(e) = prepare_output(&opts.output) {
        out.add(Outcome::DestinationProblem, e);
        return (report, out);
    }
    let mut journal = match Journal::open(&opts.output) {
        Ok(j) => j,
        Err(e) => {
            out.add(
                Outcome::DestinationProblem,
                format!("cannot write the restore journal: {}", explain(&e)),
            );
            return (report, out);
        }
    };
    let probe = destnames::probe(&opts.output, opts.windows_names);
    let _ = journal.append(&probe.journal_line());
    report.probe = Some(probe);

    let walk = Walk {
        index: o.catalog.child_index(),
    };
    let mut plan = first_plan(o, &walk, start, &trash, opts, &mut report, &mut out);
    if probe.reports_long_paths() {
        report.long_paths = long_paths(o, &walk, plan.clone(), opts, &probe, &journal);
        watch.long_paths(&report.long_paths);
    }
    let (left, all) = measure(o, &walk, plan.clone(), opts, &journal);
    let bytes = left.1;
    let free = free_space(&opts.output);
    watch.begin(left, all, free);
    if let Some(free) = free.filter(|f| *f < bytes && !opts.ignore_space) {
        out.add(
            Outcome::DestinationProblem,
            format!(
                "the restore needs {bytes} bytes and {} has {free} free; choose another disk, or start anyway with --ignore-space",
                opts.output.display()
            ),
        );
        return (report, out);
    }

    // Write folder by folder, parents first.
    let mut index = 0;
    let mut stopped = false;
    'folders: while index < plan.len() {
        let folder_rel = plan[index].rel.clone();
        let in_trash = plan[index].in_trash;
        let entries = std::mem::take(&mut plan[index].entries);
        index += 1;
        let dir = rel_path(&opts.output, &folder_rel);
        if let Err(e) = ensure_dirs(&opts.output, &folder_rel) {
            for (item, _) in &entries {
                report
                    .skipped
                    .push(format!("{}: {e}", o.catalog.display_path(item.node().id)));
            }
            out.add(
                Outcome::IncompleteRestore,
                format!("cannot use {}: {e}", dir.display()),
            );
            continue;
        }
        for (item, origin, assigned) in named(opts, &probe, &journal, &folder_rel, entries) {
            let display = o.catalog.display_path(item.node().id);
            let (name, reason, mut overwrite) = match assigned {
                Assigned::Write {
                    name,
                    reason,
                    overwrite,
                } => (name, reason, overwrite),
                Assigned::SkipExisting { name } => {
                    let is_link = fs::symlink_metadata(dir.join(&name))
                        .is_ok_and(|m| m.file_type().is_symlink());
                    if is_link {
                        report.skipped.push(format!("{display}: {name} is a symbolic link in the output; the reader never follows it"));
                    } else {
                        report.skipped.push(format!("{display}: {name} already exists in the output; skipped by the collision policy"));
                    }
                    out.add(Outcome::IncompleteRestore, "entries were skipped because the output already holds entries with their names");
                    continue;
                }
            };
            // The names were checked before; none may leave the output.
            if !plain_component(&name) {
                report.skipped.push(format!("{display}: refused name"));
                out.add(Outcome::IncompleteRestore, "a name was refused");
                continue;
            }
            let mut rel = folder_rel.clone();
            rel.push(name.clone());
            let rel_text = rel.join("/");
            if reason.is_some() || origin.is_some() {
                report.mapped.push(MapEntry {
                    written_path: rel_text.clone(),
                    original_name: item.node().name.clone(),
                    reason: reason.clone().unwrap_or_default(),
                    original_location: origin.clone(),
                });
            }
            match &item {
                Item::Folder { node } => {
                    match ensure_dirs(&opts.output, &rel) {
                        Ok(created) => {
                            if created {
                                report.created_folders += 1;
                            }
                            if reason.is_some() {
                                report.written.insert(rel_text.clone());
                            }
                            if !journal.done.contains_key(&item.journal_key()) {
                                let _ = journal.mark_done(&item.journal_key(), &rel_text);
                            }
                        }
                        Err(e) => {
                            report.skipped.push(format!("{display}: {e}"));
                            if stops(&e) {
                                out.add(Outcome::DestinationProblem, explain(&e));
                                stopped = true;
                                break 'folders;
                            }
                            out.add(Outcome::IncompleteRestore, format!("{display}: {e}"));
                            continue;
                        }
                    }
                    // Its children form the next planned folder.
                    let mut sub = Vec::new();
                    walk.collect(
                        o,
                        node.id,
                        rel.clone(),
                        opts,
                        in_trash,
                        &mut sub,
                        &mut report,
                        &mut out,
                    );
                    plan.extend(sub);
                }
                Item::File { version, .. } => {
                    if watch.stopped() {
                        report.stopped = true;
                        break 'folders;
                    }
                    let key = item.journal_key();
                    let path = rel_path(&opts.output, &rel);
                    if journal.done.get(&key) == Some(&rel_text)
                        && fs::symlink_metadata(&path).is_ok()
                    {
                        match is_restored(o, version, &path) {
                            Some(true) => {
                                report.unchanged += 1;
                                report.written.insert(rel_text);
                                continue;
                            }
                            Some(false) if opts.collision == CollisionPolicy::Overwrite => {
                                overwrite = true;
                            }
                            Some(false) => {
                                report.skipped.push(format!(
                                    "{display}: {rel_text} was changed since it was restored; --collision overwrite replaces it"
                                ));
                                out.add(
                                    Outcome::IncompleteRestore,
                                    "files were changed since they were restored and stay as they are",
                                );
                                continue;
                            }
                            // Writing it names what is wrong in the archive.
                            None => {}
                        }
                    }
                    watch.file(&display);
                    match write_file(o, opts, &mut journal, &key, &rel, version, overwrite, watch) {
                        Ok(bytes) => {
                            report.written_files += 1;
                            report.written.insert(rel_text.clone());
                            report.written_bytes += bytes;
                            watch.done(bytes);
                        }
                        Err(_) if watch.stopped() => {
                            report.stopped = true;
                            break 'folders;
                        }
                        Err(failure) => {
                            report
                                .skipped
                                .push(format!("{display}: {}", failure.message));
                            out.add(
                                failure.outcome,
                                format!(
                                    "{display} (revision {}): {}",
                                    version.revision, failure.message
                                ),
                            );
                            if failure.stop {
                                stopped = true;
                                break 'folders;
                            }
                            if failure.outcome != Outcome::DestinationProblem {
                                out.add(
                                    Outcome::IncompleteRestore,
                                    "some entries could not be restored",
                                );
                            }
                            if opts.salvage
                                && matches!(
                                    failure.outcome,
                                    Outcome::DamagedCiphertext | Outcome::MissingObjects
                                )
                            {
                                if let Some(p) = salvage(o, opts, &rel, version) {
                                    report.salvaged.push(p);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    set_folder_times(o, opts, &journal);

    report.mapped.sort();
    if let Err(e) = write_name_map(&opts.output, &report.mapped, &report.written) {
        // After a full disk the reason is known already.
        if !(stopped && stops(&e)) {
            out.add(
                Outcome::DestinationProblem,
                format!("cannot write the name map: {}", explain(&e)),
            );
        }
    }
    if !report.skipped.is_empty() {
        out.add(
            Outcome::IncompleteRestore,
            format!("{} entries were not restored", report.skipped.len()),
        );
    }
    (report, out)
}

/// The entries of one destination folder in the order of their stored names,
/// each with the name that it gets there. It changes nothing.
fn named<'a>(
    opts: &RestoreOptions,
    probe: &Probe,
    journal: &Journal,
    folder_rel: &[String],
    mut entries: Vec<(Item<'a>, Option<String>)>,
) -> Vec<(Item<'a>, Option<String>, Assigned)> {
    let dir = rel_path(&opts.output, folder_rel);
    let user: Vec<String> = fs::read_dir(&dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().to_str().map(str::to_string))
                .filter(|n| !n.starts_with(PARTIAL) && !n.starts_with(".drive-probe-"))
                .collect()
        })
        .unwrap_or_default();
    let user_dirs: HashSet<String> = user
        .iter()
        .filter(|n| fs::symlink_metadata(dir.join(n)).is_ok_and(|m| m.is_dir()))
        .map(|n| probe.key(n))
        .collect();
    let mut names = FolderNames::new(probe, user);
    if folder_rel.is_empty() {
        names.reserve(reserved(opts));
    }
    entries.sort_by_key(|(item, _)| item.sort_key());
    let assign = |(item, origin): (Item<'a>, Option<String>)| {
        let (wanted, reason) = item.wanted_name();
        let reason = match (&origin, reason) {
            (Some(origin), r) => Some(r.map_or_else(
                || format!("restored from trash, originally {origin}"),
                |r| format!("{r}; restored from trash, originally {origin}"),
            )),
            (None, r) => r,
        };
        let mergeable =
            matches!(item, Item::Folder { .. }) && user_dirs.contains(&probe.key(&wanted));
        // The name that this entry got in an earlier run is its own.
        let mine = journal.done.get(&item.journal_key()).and_then(|p| {
            let (parent, name) = p.rsplit_once('/').unwrap_or(("", p));
            (parent == folder_rel.join("/")).then(|| name.to_string())
        });
        let assigned =
            names.assign_again(&wanted, reason, opts.collision, mergeable, mine.as_deref());
        (item, origin, assigned)
    };
    entries.into_iter().map(assign).collect()
}

/// The planned paths that are longer than [`destnames::LONG_PATH`]
/// characters, found before anything is written.
fn long_paths<'a>(
    o: &'a Opened,
    walk: &Walk<'a>,
    mut plan: Vec<PlannedFolder<'a>>,
    opts: &RestoreOptions,
    probe: &Probe,
    journal: &Journal,
) -> Vec<String> {
    let mut long = Vec::new();
    let (mut r, mut u) = (RestoreReport::default(), Outcomes::default());
    let output = std::path::absolute(&opts.output).unwrap_or_else(|_| opts.output.clone());
    let mut index = 0;
    while index < plan.len() {
        let folder = plan[index].clone();
        index += 1;
        for (item, _, assigned) in named(opts, probe, journal, &folder.rel, folder.entries) {
            let Assigned::Write { name, .. } = assigned else {
                continue;
            };
            let mut rel = folder.rel.clone();
            rel.push(name);
            let full = rel_path(&output, &rel);
            if full.to_string_lossy().chars().count() > destnames::LONG_PATH {
                long.push(rel.join("/"));
            }
            if let Item::Folder { node } = &item {
                let at = folder.in_trash;
                walk.collect(o, node.id, rel, opts, at, &mut plan, &mut r, &mut u);
            }
        }
    }
    long
}

fn prepare_output(output: &Path) -> Result<(), String> {
    match fs::symlink_metadata(output) {
        Ok(m)
            if m.is_dir()
                || (m.file_type().is_symlink()
                    && fs::metadata(output).is_ok_and(|t| t.is_dir())) =>
        {
            Ok(())
        }
        Ok(_) => Err(format!("{} exists and is not a folder", output.display())),
        Err(_) => private_dirs(true)
            .create(output)
            .map_err(|e| format!("cannot create {}: {e}", output.display())),
    }
}

/// Removes the parts of files that a restore which goes on no more left in
/// its output. Whole files stay.
pub fn remove_parts(output: &Path) {
    let ours = |name: &str| {
        let id = name.strip_prefix(PARTIAL);
        id.is_some_and(|id| Id::parse_hex(id).is_ok())
    };
    let mut open = vec![output.to_path_buf()];
    while let Some(dir) = open.pop() {
        for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                open.push(e.path());
            } else if ours(&e.file_name().to_string_lossy()) {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

/// Whether the file at `path` is still the restored version. `None` when
/// the version itself cannot be read.
fn is_restored(o: &Opened, version: &VersionEntry, path: &Path) -> Option<bool> {
    let secret = crate::manifest_secret(o, version).ok()?;
    let same = || -> std::io::Result<bool> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.len() != secret.size {
            return Ok(false);
        }
        let mut hasher = blake3::Hasher::new();
        std::io::copy(&mut fs::File::open(path)?, &mut hasher)?;
        Ok(Digest(*hasher.finalize().as_bytes()) == secret.file_digest)
    };
    Some(same().unwrap_or(false))
}

/// True for a problem that every later file meets as well.
fn stops(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{QuotaExceeded, ReadOnlyFilesystem, StorageFull};
    matches!(e.kind(), StorageFull | QuotaExceeded | ReadOnlyFilesystem)
}

/// A destination error in words, with the next step.
fn explain(e: &std::io::Error) -> String {
    use std::io::ErrorKind::{QuotaExceeded, ReadOnlyFilesystem, StorageFull};
    match e.kind() {
        StorageFull | QuotaExceeded => {
            "the disk is full; free space or choose another disk, then run the same command again"
                .into()
        }
        ReadOnlyFilesystem => {
            "the output is on a read-only disk; choose another, then run the command again".into()
        }
        _ => e.to_string(),
    }
}

fn push_file<'a>(
    n: &'a Node,
    opts: &RestoreOptions,
    entries: &mut Vec<(Item<'a>, Option<String>)>,
    origin: Option<String>,
) {
    let current = n.current_version();
    if let Some(revision) = opts.version_revision {
        // One revision can commit several; the last is the state it left.
        if let Some(v) = n
            .versions
            .iter()
            .rev()
            .find(|v| v.revision == revision && !v.purged)
        {
            let is_current = current.map(|c| c.version_id) == Some(v.version_id);
            entries.push((
                Item::File {
                    node: n,
                    version: v,
                    current: is_current,
                },
                origin,
            ));
        }
        return;
    }
    if let Some(v) = current {
        if !v.purged {
            entries.push((
                Item::File {
                    node: n,
                    version: v,
                    current: true,
                },
                origin.clone(),
            ));
        }
    }
    if !opts.current_only {
        for v in n.retained_versions() {
            entries.push((
                Item::File {
                    node: n,
                    version: v,
                    current: false,
                },
                origin.clone(),
            ));
        }
    }
}

/// The tree by folder, for a walk over it.
struct Walk<'a> {
    index: HashMap<Id, Vec<&'a Node>>,
}

impl<'a> Walk<'a> {
    /// Adds the children of a folder as one planned folder.
    #[allow(clippy::too_many_arguments)]
    fn collect(
        &self,
        o: &'a Opened,
        folder: Id,
        rel: Vec<String>,
        opts: &RestoreOptions,
        in_trash: bool,
        plan: &mut Vec<PlannedFolder<'a>>,
        report: &mut RestoreReport,
        out: &mut Outcomes,
    ) {
        let mut entries = Vec::new();
        for n in self.index.get(&folder).into_iter().flatten() {
            if n.trashed.is_none() || in_trash {
                self.push(o, n, opts, &mut entries, report, out);
            }
        }
        plan.push(PlannedFolder {
            in_trash,
            rel,
            entries,
        });
    }

    /// Adds one node. A name that breaks the vault rules is refused here,
    /// with its subtree.
    fn push(
        &self,
        o: &Opened,
        n: &'a Node,
        opts: &RestoreOptions,
        entries: &mut Vec<(Item<'a>, Option<String>)>,
        report: &mut RestoreReport,
        out: &mut Outcomes,
    ) {
        if n.purged || (n.is_system() && !opts.include_system) {
            return;
        }
        if let Some(problem) = n.name_problem() {
            report.skipped.push(format!(
                "{} in {}: refused, {}",
                n.name_text().escape_debug(),
                o.catalog.display_path(n.parent),
                problem.text()
            ));
            out.add(
                Outcome::IncompleteRestore,
                "entries with names that break the vault rules were refused",
            );
            return;
        }
        match n.kind {
            NodeKind::Folder => entries.push((Item::Folder { node: n }, None)),
            NodeKind::File => push_file(n, opts, entries, None),
        }
    }
}

fn rel_path(output: &Path, rel: &[String]) -> PathBuf {
    let mut p = output.to_path_buf();
    for c in rel {
        p.push(c);
    }
    p
}

/// True for a name that stays in its folder.
fn plain_component(c: &str) -> bool {
    !(c.is_empty() || c == "." || c == ".." || c.contains('/') || c.contains('\0'))
}

/// Creates each folder of `rel` below the output, refusing links.
fn ensure_dirs(output: &Path, rel: &[String]) -> std::io::Result<bool> {
    let mut p = output.to_path_buf();
    let mut created = false;
    for c in rel {
        if !plain_component(c) {
            return Err(std::io::Error::other(format!(
                "refused path component {c:?}"
            )));
        }
        p.push(c);
        created = ensure_plain_dir(&p)?;
    }
    Ok(created)
}

struct Failure {
    outcome: Outcome,
    message: String,
    /// The rest of the restore would fail the same way.
    stop: bool,
}

fn fail(outcome: Outcome, message: impl Into<String>) -> Failure {
    Failure {
        outcome,
        message: message.into(),
        stop: false,
    }
}

fn io_fail(e: std::io::Error) -> Failure {
    Failure {
        outcome: Outcome::DestinationProblem,
        message: explain(&e),
        stop: stops(&e),
    }
}

#[allow(clippy::too_many_arguments)]
fn write_file(
    o: &Opened,
    opts: &RestoreOptions,
    journal: &mut Journal,
    key: &str,
    rel: &[String],
    version: &VersionEntry,
    overwrite: bool,
    watch: &dyn Watch,
) -> Result<u64, Failure> {
    let m = o
        .archive
        .version_manifest(version, &o.history)
        .map_err(|e| fail(crate::kind_outcome(e.kind), e.message))?;
    let vkey = o
        .archive
        .version_key(m, &o.keyring)
        .map_err(|e| fail(Outcome::WrongKey, e.message))?;
    let secret = m.manifest.open_secret(&vkey).map_err(|e| {
        fail(
            Outcome::DamagedCiphertext,
            format!("manifest secret: {}", e.message),
        )
    })?;
    let final_path = rel_path(&opts.output, rel);
    let dir = final_path.parent().expect("files have a folder");
    let partial = dir.join(format!("{PARTIAL}{}", version.version_id.hex()));
    if let Ok(meta) = fs::symlink_metadata(&partial) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(fail(
                Outcome::DestinationProblem,
                format!("{} is not a regular file", partial.display()),
            ));
        }
    }
    let mut file = open_partial(&partial).map_err(io_fail)?;
    let mut whole = blake3::Hasher::new();
    // Resume: keep the durable segments that still match the manifest.
    let mut start = 0;
    if let Some(&(done, offset)) = journal.segments.get(key) {
        let mut ok = true;
        let mut expected = 0u64;
        let mut buf = Vec::new();
        file.seek(SeekFrom::Start(0)).map_err(io_fail)?;
        for s in secret.segments.iter().take(done + 1) {
            buf.resize(s.plaintext_length as usize, 0);
            if file.read_exact(&mut buf).is_err() || Digest::of(&buf) != s.plaintext_digest {
                ok = false;
                break;
            }
            whole.update(&buf);
            expected += s.plaintext_length;
        }
        if ok && expected == offset {
            start = done + 1;
        } else {
            whole = blake3::Hasher::new();
            start = 0;
        }
    }
    let offset: u64 = secret
        .segments
        .iter()
        .take(start)
        .map(|s| s.plaintext_length)
        .sum();
    file.set_len(offset).map_err(io_fail)?;
    file.seek(SeekFrom::Start(offset)).map_err(io_fail)?;
    let mut written = offset;
    watch.part(written);
    // Segments are read ahead where the source gains by it. Each has up to
    // 32 MiB, so only few are in memory.
    let ahead = o.archive.sources.iter().map(|s| s.parallel()).max();
    let ahead = ahead.unwrap_or(1).min(SEGMENTS_AHEAD);
    let mut segments = m
        .manifest
        .segments
        .iter()
        .zip(&secret.segments)
        .enumerate()
        .skip(start);
    std::thread::scope(|scope| -> Result<(), Failure> {
        let mut reads = std::collections::VecDeque::new();
        loop {
            if watch.stopped() {
                // What is written stays for the next run.
                return Err(fail(Outcome::IncompleteRestore, "stopped"));
            }
            while reads.len() < ahead {
                let Some((i, (seg, s))) = segments.next() else {
                    break;
                };
                reads.push_back((i, seg, s, scope.spawn(move || o.archive.fetch_segment(seg))));
            }
            let Some((i, seg, s, read)) = reads.pop_front() else {
                return Ok(());
            };
            let bytes = read
                .join()
                .expect("a read does not panic")
                .into_bytes(&seg.object_id)
                .map_err(|e| {
                    fail(
                        crate::kind_outcome(e.kind),
                        format!("segment {i}: {}", e.message),
                    )
                })?;
            let plain = Archive::open_segment(&bytes, seg, s, &vkey).map_err(|e| {
                fail(
                    Outcome::DamagedCiphertext,
                    format!("segment {i}: {}", e.message),
                )
            })?;
            file.write_all(&plain).map_err(io_fail)?;
            file.sync_data().map_err(io_fail)?;
            whole.update(&plain);
            written += plain.len() as u64;
            watch.part(written);
            journal
                .append(&format!("seg {key} {i} {written}"))
                .map_err(io_fail)?;
        }
    })?;
    if Digest(*whole.finalize().as_bytes()) != secret.file_digest || written != secret.size {
        let _ = fs::remove_file(&partial);
        return Err(fail(
            Outcome::DamagedCiphertext,
            "the whole-file digest does not match the manifest",
        ));
    }
    file.sync_all().map_err(io_fail)?;
    drop(file);
    place(&partial, &final_path, overwrite).map_err(|e| {
        let _ = fs::remove_file(&partial);
        io_fail(e)
    })?;
    set_mtime(&final_path, secret.mtime_ns);
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
    journal.mark_done(key, &rel.join("/")).map_err(io_fail)?;
    Ok(secret.size)
}

/// The segments of one file that are read at the same time.
const SEGMENTS_AHEAD: usize = 4;

/// Sets the recorded modification time. A failure changes nothing else.
fn set_mtime(path: &Path, ns: i64) {
    let time = if ns >= 0 {
        std::time::UNIX_EPOCH + std::time::Duration::from_nanos(ns as u64)
    } else {
        std::time::UNIX_EPOCH - std::time::Duration::from_nanos(ns.unsigned_abs())
    };
    if let Ok(f) = fs::File::open(path) {
        let _ = f.set_times(fs::FileTimes::new().set_modified(time));
    }
}

fn open_partial(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc_nofollow());
    }
    options.open(path)
}

#[cfg(target_os = "linux")]
fn libc_nofollow() -> i32 {
    0o400000
}

#[cfg(all(unix, not(target_os = "linux")))]
fn libc_nofollow() -> i32 {
    0x0100
}

/// Moves the verified partial file to its final name. Without an explicit
/// overwrite, an existing entry is never replaced.
fn place(partial: &Path, final_path: &Path, overwrite: bool) -> std::io::Result<()> {
    if overwrite {
        if let Ok(meta) = fs::symlink_metadata(final_path) {
            if meta.is_dir() || meta.file_type().is_symlink() {
                return Err(std::io::Error::other(format!(
                    "{} is a folder or a link; it is not overwritten",
                    final_path.display()
                )));
            }
        }
        return fs::rename(partial, final_path);
    }
    match fs::hard_link(partial, final_path) {
        Ok(()) => fs::remove_file(partial),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        Err(_) => {
            // The file system has no hard links. Check, then rename.
            if fs::symlink_metadata(final_path).is_ok() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("{} exists", final_path.display()),
                ));
            }
            fs::rename(partial, final_path)
        }
    }
}

/// Writes what can be read of a damaged version into the salvage folder,
/// named as unverified. Missing or damaged parts are zeros.
fn salvage(
    o: &Opened,
    opts: &RestoreOptions,
    rel: &[String],
    version: &VersionEntry,
) -> Option<String> {
    let m = o.archive.version_manifest(version, &o.history).ok()?;
    let vkey = o.archive.version_key(m, &o.keyring).ok()?;
    let secret = m.manifest.open_secret(&vkey).ok()?;
    let mut target = vec![SALVAGE_FOLDER.to_string()];
    target.extend(rel[..rel.len() - 1].iter().cloned());
    ensure_dirs(&opts.output, &target).ok()?;
    let name = format!("{} (UNVERIFIED)", rel.last()?);
    target.push(name);
    let path = rel_path(&opts.output, &target);
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .ok()?;
    for (seg, s) in m.manifest.segments.iter().zip(&secret.segments) {
        let mut plain = vec![0u8; s.plaintext_length as usize];
        let key = drive_archive::layout::object_key(&o.archive.bootstrap.vault_id, &seg.object_id);
        let raw = o.archive.sources.iter().find_map(|src| {
            src.get(&key, drive_archive::crypto::MAX_SEGMENT_CIPHERTEXT + 64)
                .ok()
                .flatten()
        });
        if let Some(raw) = raw {
            if raw.len() > drive_archive::record::HEADER_BYTES {
                let body_end = raw.len().saturating_sub(1);
                let ct = &raw[drive_archive::record::HEADER_BYTES..body_end];
                let got = salvage_age(ct, &vkey);
                let n = got.len().min(plain.len());
                plain[..n].copy_from_slice(&got[..n]);
            }
        }
        out.write_all(&plain).ok()?;
    }
    out.sync_all().ok()?;
    Some(target.join("/"))
}

/// Decrypts an age file as far as it authenticates.
fn salvage_age(ct: &[u8], key: &drive_archive::crypto::Identity) -> Vec<u8> {
    let secret = key.secret();
    let Ok(identity) =
        age::secrecy::ExposeSecret::expose_secret(&secret).parse::<age::x25519::Identity>()
    else {
        return Vec::new();
    };
    let Ok(dec) = age::Decryptor::new_buffered(ct) else {
        return Vec::new();
    };
    let Ok(mut reader) = dec.decrypt(std::iter::once(&identity as &dyn age::Identity)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 65536];
    while let Ok(n) = reader.read(&mut buf) {
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

fn set_folder_times(o: &Opened, opts: &RestoreOptions, journal: &Journal) {
    for (key, rel) in &journal.done {
        let Some(hex) = key.strip_prefix("dir:") else {
            continue;
        };
        let Ok(id) = Id::parse_hex(hex) else { continue };
        let Some(node) = o.catalog.nodes.get(&id) else {
            continue;
        };
        if let Some(ns) = node.mtime_ns {
            let path = opts.output.join(rel);
            if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                set_mtime(&path, ns);
            }
        }
    }
}

const NAME_MAP_FORMAT: &str = "drive-restore-name-map/1";

/// The entries of the name map by written path; none when there is no file.
fn read_name_map(path: &Path) -> std::io::Result<BTreeMap<String, serde_json::Value>> {
    let other = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_string());
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e),
        Ok(m) if !m.is_file() => return Err(other("it is not a regular file")),
        Ok(_) => {}
    }
    let doc: serde_json::Value =
        serde_json::from_slice(&fs::read(path)?).map_err(|_| other("it is not a name map"))?;
    if doc["format"] != NAME_MAP_FORMAT {
        return Err(other("it is not a name map"));
    }
    let list = doc["entries"].as_array().cloned().unwrap_or_default();
    Ok(list
        .into_iter()
        .filter_map(|e| Some((e["writtenPath"].as_str()?.to_string(), e)))
        .collect())
}

/// Records the mapped names of one run beside the entries of earlier runs.
/// `written` holds the paths that this run wrote or found done. An earlier
/// entry stays while its file does: one that this run did not write replaces
/// no entry, and a file under its own name ends the entry of its path. A file
/// that is no name map is never replaced.
pub fn write_name_map(
    output: &Path,
    mapped: &[MapEntry],
    written: &BTreeSet<String>,
) -> std::io::Result<()> {
    let path = output.join(NAME_MAP);
    let mut entries = match read_name_map(&path) {
        Ok(entries) => entries,
        Err(_) if mapped.is_empty() => return Ok(()),
        Err(e) => {
            return Err(std::io::Error::new(
                e.kind(),
                format!("{NAME_MAP} is left as it is: {e}"),
            ))
        }
    };
    let before = entries.len();
    entries.retain(|p, _| !written.contains(p));
    if mapped.is_empty() && entries.len() == before {
        return Ok(());
    }
    for m in mapped {
        if entries.contains_key(&m.written_path) {
            continue;
        }
        entries.insert(
            m.written_path.clone(),
            serde_json::json!({
                "writtenPath": m.written_path,
                "originalNameBase64": B64.encode(&m.original_name),
                "originalName": String::from_utf8_lossy(&m.original_name),
                "reason": m.reason,
                "originalLocation": m.original_location,
            }),
        );
    }
    let doc = serde_json::json!({
        "format": NAME_MAP_FORMAT,
        "note": "The only source for reversing a mapping. Never decode a written name from its characters.",
        "entries": entries.into_values().collect::<Vec<_>>(),
    });
    let text = serde_json::to_vec_pretty(&doc).expect("json");
    if fs::read(&path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    write_synced(&path, &text)
}
