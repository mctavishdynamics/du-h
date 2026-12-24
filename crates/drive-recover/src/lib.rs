//! The standalone recovery reader. It discovers, authenticates, lists,
//! verifies and restores a vault from raw objects and one recovery kit. It
//! makes no request other than reads from the given storage, and it never
//! writes to the archive.

pub mod destnames;
pub mod outcome;
pub mod progress;
pub mod restore;
pub mod s3;
mod volume;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use age::secrecy::SecretString;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use drive_archive::archive::Archive;
use drive_archive::catalog::{Catalog, KeyRing, Node, NodeKind};
use drive_archive::history::History;
use drive_archive::kit::{self, Kit, KitFile};
use drive_archive::model::ManifestSecret;
use drive_archive::recover::{self, finding_of, Finding, Findings};
use drive_archive::source::{LocalDir, Source, Unopened};
use drive_archive::{ArchiveError, Digest, ErrorKind, Id};

use outcome::{Outcome, Outcomes};
use progress::{Counted, Progress};

/// The options that every command shares.
#[derive(Clone, Debug, Default)]
pub struct CommonOptions {
    pub key_file: PathBuf,
    pub passphrase_file: Option<PathBuf>,
    pub sources: Vec<String>,
    pub branch: Option<String>,
    pub revision: Option<u64>,
    pub from_snapshot: Option<u64>,
    pub checkpoint: Option<PathBuf>,
    pub include_system: bool,
    /// How `s3://` sources are reached.
    pub s3: s3::S3Options,
}

/// An opened vault, as far as the sources allow.
pub struct Opened {
    pub kit: Kit,
    pub archive: Archive,
    pub history: History,
    pub catalog: Catalog,
    pub keyring: KeyRing,
    pub freshness: String,
    pub outcomes: Outcomes,
    pub snapshots: Vec<drive_archive::snapshot::SnapshotReport>,
}

/// Text for the terminal. Names come from the vault, and a name may hold
/// line breaks and control sequences: they are shown as escapes, so that no
/// name can hide a line or write one.
pub fn shown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let hidden = c.is_control()
            || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
        if hidden {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

pub fn kind_outcome(kind: ErrorKind) -> Outcome {
    outcomes_of(Findings {
        items: vec![(finding_of(kind), String::new())],
    })
    .items[0]
        .0
}

/// Reads the kit from a file path. Key material is never accepted as
/// command-line text or an environment variable.
pub fn read_kit(path: &Path, passphrase_file: Option<&Path>) -> Result<Kit, (Outcome, String)> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        (
            Outcome::Usage,
            format!("cannot read the kit {}: {e}", path.display()),
        )
    })?;
    let file = Kit::parse(&text).map_err(|e| {
        let outcome = if e.kind == ErrorKind::Unsupported {
            Outcome::UnsupportedFormat
        } else {
            Outcome::WrongKey
        };
        (
            outcome,
            format!("the kit {} cannot be read: {}", path.display(), e.message),
        )
    })?;
    match file {
        KitFile::Open(kit) => Ok(kit),
        protected @ KitFile::Protected(_) => {
            let passphrase = match passphrase_file {
                Some(p) => {
                    let text = std::fs::read_to_string(p).map_err(|e| {
                        (Outcome::Usage, format!("cannot read {}: {e}", p.display()))
                    })?;
                    SecretString::from(text.lines().next().unwrap_or("").to_string())
                }
                None => {
                    let entered = rpassword::prompt_password("The kit is protected. Passphrase: ")
                        .map_err(|e| {
                            (Outcome::Usage, format!("cannot read the passphrase: {e}"))
                        })?;
                    SecretString::from(entered)
                }
            };
            protected.unlock(passphrase).map_err(|e| match e.kind {
                ErrorKind::Unsupported => (Outcome::UnsupportedFormat, e.message),
                _ => (Outcome::WrongKey, e.message),
            })
        }
    }
}

/// Opens every source: local directories, and `s3://bucket/prefix` roots
/// read with a local credential profile. One that does not open keeps its
/// place as an access problem, unless none opens.
pub fn open_sources(
    specs: &[String],
    s3: &s3::S3Options,
) -> Result<Vec<Box<dyn Source>>, (Outcome, String)> {
    if specs.is_empty() {
        return Err((Outcome::Usage, "give at least one --source".into()));
    }
    let mut out: Vec<Box<dyn Source>> = Vec::new();
    let mut failed = Vec::new();
    for spec in specs {
        let opened: Result<Box<dyn Source>, _> = if spec.starts_with("s3://") {
            s3::S3Source::open(spec, s3).map(|s| Box::new(s) as _)
        } else {
            LocalDir::open(spec).map(|d| Box::new(d) as _)
        };
        match opened {
            Ok(source) => out.push(Box::new(Counted::new(source))),
            Err(e) => {
                failed.push(e.message.clone());
                out.push(Box::new(Unopened {
                    name: spec.clone(),
                    reason: e.message,
                }));
            }
        }
    }
    if failed.len() == specs.len() {
        return Err((Outcome::InsufficientAccess, failed.join("; ")));
    }
    Ok(out)
}

/// Discovers and verifies the vault of the kit across the sources, and
/// replays its catalog.
pub fn open(opts: &CommonOptions) -> Result<Opened, Outcomes> {
    let kit =
        read_kit(&opts.key_file, opts.passphrase_file.as_deref()).map_err(|(o, m)| fail(o, m))?;
    let hints = kit.location_hints.clone();
    let opened = open_with(opts, kit);
    // The next question is where the vault is, and the kit may know.
    if opened
        .as_ref()
        .is_err_and(|o| o.exit_code() != Outcome::Usage.code())
    {
        print_locations(&hints);
    }
    opened
}

fn fail(o: Outcome, m: String) -> Outcomes {
    let mut outs = Outcomes::default();
    outs.add(o, m);
    outs
}

/// The locations that the kit names.
fn print_locations(hints: &[String]) {
    if hints.is_empty() {
        println!("the kit names no location of the archive");
        return;
    }
    println!("where the archive was when the kit was made; it may have moved since");
    for hint in hints {
        println!("  location in the kit: {}", shown(hint));
    }
}

fn open_with(opts: &CommonOptions, kit: Kit) -> Result<Opened, Outcomes> {
    let sources = open_sources(&opts.sources, &opts.s3).map_err(|(o, m)| fail(o, m))?;
    let checkpoint = match &opts.checkpoint {
        Some(path) => Some(std::fs::read(path).map_err(|e| {
            fail(
                Outcome::Usage,
                format!("cannot read the checkpoint {}: {e}", path.display()),
            )
        })?),
        None => None,
    };
    let options = recover::Options {
        branch: opts.branch.clone(),
        revision: opts.revision,
        from_snapshot: opts.from_snapshot,
        checkpoint: checkpoint.as_deref(),
    };
    let opened = recover::open(kit, sources, &options).map_err(outcomes_of)?;
    Ok(opened.into())
}

impl From<recover::Opened> for Opened {
    fn from(opened: recover::Opened) -> Self {
        Self {
            outcomes: outcomes_of(opened.findings),
            kit: opened.kit,
            archive: opened.archive,
            history: opened.history,
            catalog: opened.catalog,
            keyring: opened.keyring,
            freshness: opened.freshness,
            snapshots: opened.snapshots,
        }
    }
}

/// The reader outcome of each finding.
pub fn outcomes_of(findings: Findings) -> Outcomes {
    let mut outcomes = Outcomes::default();
    for (f, reason) in findings.items {
        outcomes.add(
            match f {
                Finding::Usage => Outcome::Usage,
                Finding::WrongKey => Outcome::WrongKey,
                Finding::InsufficientAccess => Outcome::InsufficientAccess,
                Finding::UnsupportedFormat => Outcome::UnsupportedFormat,
                Finding::MissingObjects => Outcome::MissingObjects,
                Finding::MissingRevision => Outcome::MissingRevision,
                Finding::DamagedCiphertext => Outcome::DamagedCiphertext,
                Finding::ConflictingHistories => Outcome::ConflictingHistories,
            },
            reason,
        );
    }
    outcomes
}

// ---------------------------------------------------------------------------
// inspect

pub fn inspect(o: &Opened) {
    let a = &o.archive;
    println!("vault {}", a.bootstrap.vault_id);
    println!(
        "  trust anchor matches the kit; bootstrap {} verifies",
        a.bootstrap_digest.short()
    );
    println!(
        "  archive format {}; name key {}",
        a.bootstrap.archive_format, a.bootstrap.name_key_version
    );
    println!("  created {}", kit::format_time(a.bootstrap.created_at));
    let head = o.history.head_number();
    println!("history");
    println!(
        "  {} verified revisions; head {head}",
        o.history.chain.len()
    );
    if let Some(h) = o.history.head() {
        println!("  head digest {}", h.digest);
        let epochs: Vec<String> = h
            .state
            .recovery_pins
            .keys()
            .map(|e| e.to_string())
            .collect();
        println!(
            "  recovery epochs {}; this kit opens epoch {}",
            epochs.join(", "),
            o.kit.recovery_epoch
        );
        println!("  devices with grants: {}", h.state.grants.len());
    }
    for b in &o.history.branches {
        if o.history.branches.len() > 1 {
            println!(
                "  branch: head {} ({}) from revision {}{}",
                b.head_number,
                b.head_digest.short(),
                b.fork_point,
                if b.abandoned {
                    ", abandoned by a continuation"
                } else {
                    ""
                }
            );
        }
    }
    for r in &o.history.rejected {
        println!(
            "  rejected revision {} ({}): {}",
            r.number,
            r.digest.short(),
            r.reason
        );
    }
    println!("  freshness: {}", o.freshness);
    if !o.snapshots.is_empty() {
        println!("snapshots");
        for s in &o.snapshots {
            println!("  {} ({})", s.line(), s.digest.short());
        }
    }
    print_locations(&o.kit.location_hints);
    for r in &o.catalog.storage_roots {
        println!("  storage root of the catalog: {}", shown(&r.location_hint));
    }
    println!("roots");
    for r in &a.reports {
        let top = r.revisions.keys().next_back().copied().unwrap_or(0);
        let covered = o
            .history
            .chain
            .iter()
            .map(|&i| &o.history.nodes[i])
            .filter(|n| {
                r.revisions
                    .get(&n.number)
                    .is_some_and(|d| d.contains(&n.digest))
            })
            .count();
        let lag = if top < head {
            format!(", lags by {} revisions", head - top)
        } else {
            String::new()
        };
        println!(
            "  {}: {} records, holds {covered} of {} verified revisions up to {top}{lag}{}",
            r.name,
            r.records,
            o.history.chain.len(),
            if r.bootstrap.is_some() {
                ""
            } else {
                ", no bootstrap"
            }
        );
        if let Some(e) = &r.access_error {
            println!("    access error: {e}");
        }
    }
    if !a.ignored.is_empty() {
        let list: Vec<String> = a.ignored.iter().map(|(k, v)| format!("{v} {k}")).collect();
        println!("  records that recovery does not need: {}", list.join(", "));
    }
    for p in &a.problems {
        println!(
            "  damaged copy {} in {}: {}",
            shown(&p.key),
            shown(&p.source),
            shown(&p.message)
        );
    }
    for anomaly in &o.catalog.anomalies {
        println!("  catalog anomaly: {}", shown(anomaly));
    }
}

/// Says that the tree differs from what was written, after every command
/// that shows or uses it.
pub fn print_skipped_operations(o: &Opened, all: bool) {
    const SHOWN: usize = 10;
    let skipped = &o.catalog.anomalies;
    match skipped.len() {
        0 => return,
        1 => println!("1 catalog operation breaks a rule and was skipped"),
        n => println!("{n} catalog operations break a rule and were skipped"),
    }
    if !all {
        for a in skipped.iter().take(SHOWN) {
            println!("  {}", shown(a));
        }
        if skipped.len() > SHOWN {
            println!("  inspect lists all of them");
        }
    }
}

// ---------------------------------------------------------------------------
// list

fn manifest_secret(
    o: &Opened,
    version: &drive_archive::catalog::VersionEntry,
) -> Result<ManifestSecret, ArchiveError> {
    let m = o.archive.version_manifest(version, &o.history)?;
    let key = o.archive.version_key(m, &o.keyring)?;
    m.manifest.open_secret(&key)
}

pub fn list(o: &Opened, include_system: bool) {
    let Some(root) = o.catalog.root else {
        println!("(no catalog)");
        return;
    };
    println!(
        "vault {} at revision {}",
        o.archive.bootstrap.vault_id, o.catalog.revision
    );
    let index = o.catalog.child_index();
    list_folder(o, &index, root, 1, include_system, false);
    let system = o.catalog.system_area();
    let trashed: Vec<&Node> = o
        .catalog
        .nodes
        .values()
        .filter(|n| n.trashed.is_some() && !n.purged && !o.catalog.in_trash(n.parent))
        .filter(|n| include_system || !system.contains(&n.id))
        .map(|n| &**n)
        .collect();
    if !trashed.is_empty() {
        println!("trash");
        for n in trashed {
            let t = n.trashed.as_ref().expect("trashed");
            println!(
                "  {}{}  (from {}, trashed at revision {})",
                shown(&n.name_text()),
                if n.kind == NodeKind::Folder { "/" } else { "" },
                shown(&o.catalog.display_path(t.original_parent)),
                t.revision
            );
            if n.kind == NodeKind::Folder {
                list_folder(o, &index, n.id, 2, include_system, true);
            }
        }
    }
}

fn list_folder(
    o: &Opened,
    index: &HashMap<Id, Vec<&Node>>,
    folder: Id,
    depth: usize,
    include_system: bool,
    inside_trash: bool,
) {
    let indent = "  ".repeat(depth);
    for n in index.get(&folder).into_iter().flatten() {
        if n.purged || (n.trashed.is_some() && !inside_trash) || (n.is_system() && !include_system)
        {
            continue;
        }
        let marker = match n.name_problem() {
            Some(p) => format!("  [invalid name: {}]", p.text()),
            None => String::new(),
        };
        match n.kind {
            NodeKind::Folder => {
                println!("{indent}{}/{marker}", shown(&n.name_text()));
                list_folder(o, index, n.id, depth + 1, include_system, inside_trash);
            }
            NodeKind::File => {
                let current = n.current_version();
                let size = current
                    .map(|v| match manifest_secret(o, v) {
                        Ok(s) => format!("{} bytes", s.size),
                        Err(e) => format!("unreadable: {}", e.message),
                    })
                    .unwrap_or_default();
                println!(
                    "{indent}{}  ({size}, revision {}){marker}",
                    shown(&n.name_text()),
                    current.map_or(0, |v| v.revision)
                );
                for v in n.retained_versions() {
                    println!("{indent}  retained version from revision {}", v.revision);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// verify

/// The selected versions: every current and retained version that is not
/// purged, in the subtree of `path`, including trash.
pub fn selected_versions<'a>(
    o: &'a Opened,
    path: Option<&str>,
    include_system: bool,
) -> Result<Vec<(&'a Node, &'a drive_archive::catalog::VersionEntry)>, String> {
    let scope = match path {
        Some(p) => Some(o.catalog.lookup_with_trash(p).ok_or_else(|| {
            format!("{p} is not in the vault at revision {}", o.catalog.revision)
        })?),
        None => None,
    };
    let mut out = Vec::new();
    let system = if include_system {
        HashSet::new()
    } else {
        o.catalog.system_area()
    };
    for n in o.catalog.nodes.values() {
        if n.kind != NodeKind::File || n.purged {
            continue;
        }
        if system.contains(&n.id) {
            continue;
        }
        if let Some(s) = scope {
            if !o.catalog.is_ancestor_or_self(s, n.id) {
                continue;
            }
        }
        for v in &n.versions {
            if !v.purged {
                out.push((&**n, v));
            }
        }
    }
    Ok(out)
}

pub fn verify(o: &mut Opened, path: Option<&str>, full: bool, include_system: bool) -> Outcomes {
    let mut out = Outcomes::default();
    let versions = match selected_versions(o, path, include_system) {
        Ok(v) => v,
        Err(e) => {
            out.add(Outcome::Usage, e);
            return out;
        }
    };
    let (mut ok_objects, mut missing, mut damaged, mut unreadable, mut ok_versions) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut damaged_copies: BTreeMap<String, usize> = BTreeMap::new();
    let mut unreadable_copies: BTreeMap<String, usize> = BTreeMap::new();
    let mut progress = Progress::new("verified");
    progress.total = Some((versions.len(), 0));
    for (node, v) in &versions {
        progress.show(&o.catalog.display_path(node.id));
        let label = format!(
            "{} (revision {})",
            o.catalog.display_path(node.id),
            v.revision
        );
        let m = match o.archive.version_manifest(v, &o.history) {
            Ok(m) => m,
            Err(e) => {
                out.add(kind_outcome(e.kind), format!("{label}: {}", e.message));
                continue;
            }
        };
        let key = match o.archive.version_key(m, &o.keyring) {
            Ok(k) => k,
            Err(e) => {
                out.add(Outcome::WrongKey, format!("{label}: {}", e.message));
                continue;
            }
        };
        let secret = match m.manifest.open_secret(&key) {
            Ok(s) => s,
            Err(e) => {
                out.add(
                    Outcome::DamagedCiphertext,
                    format!("{label}: manifest secret: {}", e.message),
                );
                continue;
            }
        };
        let mut version_ok = true;
        let mut whole = blake3::Hasher::new();
        for (seg, s) in m.manifest.segments.iter().zip(&secret.segments) {
            let fetch = o.archive.fetch_segment(seg);
            for (source, _) in &fetch.damaged {
                *damaged_copies.entry(source.clone()).or_default() += 1;
            }
            for (source, _) in &fetch.unreadable {
                *unreadable_copies.entry(source.clone()).or_default() += 1;
            }
            match &fetch.bytes {
                Some(bytes) => {
                    ok_objects += 1;
                    if full {
                        match Archive::open_segment(bytes, seg, s, &key) {
                            Ok(plain) => {
                                whole.update(&plain);
                            }
                            Err(e) => {
                                version_ok = false;
                                damaged += 1;
                                out.add(
                                    Outcome::DamagedCiphertext,
                                    format!("{label}: segment {}: {}", seg.object_id, e.message),
                                );
                            }
                        }
                    }
                }
                None => {
                    version_ok = false;
                    let e = fetch.into_bytes(&seg.object_id).expect_err("no bytes");
                    match e.kind {
                        ErrorKind::Access => unreadable += 1,
                        ErrorKind::Missing => missing += 1,
                        _ => damaged += 1,
                    }
                    out.add(kind_outcome(e.kind), format!("{label}: {}", e.message));
                }
            }
        }
        if full && version_ok && Digest(*whole.finalize().as_bytes()) != secret.file_digest {
            version_ok = false;
            out.add(
                Outcome::DamagedCiphertext,
                format!("{label}: the whole-file digest does not match"),
            );
        }
        progress.add(secret.size);
        if version_ok {
            ok_versions += 1;
        }
    }
    println!(
        "verified {ok_versions} of {} versions; {ok_objects} objects authenticate, {missing} missing, {damaged} damaged, {unreadable} unreadable{}",
        versions.len(),
        if full { "; every byte read and checked" } else { "" }
    );
    for (source, count) in damaged_copies {
        println!("  {count} damaged copies in {source}");
    }
    for (source, count) in unreadable_copies {
        println!("  {count} copies in {source} could not be read");
    }
    out
}

// ---------------------------------------------------------------------------
// export-catalog

pub fn export_catalog(o: &Opened, output: &Path, include_system: bool) -> Result<usize, String> {
    use serde_json::json;
    let mut nodes = Vec::new();
    let system = o.catalog.system_area();
    for n in o.catalog.nodes.values() {
        if Some(n.id) == o.catalog.root || (!include_system && system.contains(&n.id)) {
            continue;
        }
        let versions: Vec<_> = n
            .versions
            .iter()
            .map(|v| {
                let secret = manifest_secret(o, v).ok();
                json!({
                    "versionId": v.version_id.hex(),
                    "manifestDigest": v.manifest_digest.hex(),
                    "revision": v.revision,
                    "current": n.current_version().map(|c| c.version_id) == Some(v.version_id),
                    "purged": v.purged,
                    "size": secret.as_ref().map(|s| s.size),
                    "fileDigest": secret.as_ref().map(|s| s.file_digest.hex()),
                    "mtimeNs": secret.as_ref().map(|s| s.mtime_ns),
                })
            })
            .collect();
        nodes.push(json!({
            "nodeId": n.id.hex(),
            "kind": if n.kind == NodeKind::Folder { "folder" } else { "file" },
            "parentId": n.parent.hex(),
            "nameBase64": B64.encode(&n.name),
            "name": n.name_text(),
            "path": o.catalog.display_path(n.id),
            "mtimeNs": n.mtime_ns,
            "trashed": n.trashed.as_ref().map(|t| json!({"revision": t.revision, "originalParent": t.original_parent.hex()})),
            "purged": n.purged,
            "versions": versions,
        }));
    }
    let doc = json!({
        "format": "drive-catalog-export/1",
        "vaultId": o.archive.bootstrap.vault_id.hex(),
        "revision": o.catalog.revision,
        "headDigest": o.history.head().map(|h| h.digest.hex()),
        "freshness": o.freshness,
        "rootId": o.catalog.root.map(|r| r.hex()),
        "nodes": nodes,
    });
    let text = serde_json::to_vec_pretty(&doc).expect("json");
    restore::write_synced(output, &text)
        .map_err(|e| format!("cannot write {}: {e}", output.display()))?;
    Ok(nodes_len(&doc))
}

fn nodes_len(doc: &serde_json::Value) -> usize {
    doc["nodes"].as_array().map_or(0, Vec::len)
}
