//! The standalone recovery reader. It discovers, authenticates, lists,
//! verifies and restores a vault from raw objects and one recovery kit. It
//! makes no request other than reads from the given storage, and it never
//! writes to the archive.

pub mod destnames;
pub mod outcome;
pub mod restore;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use age::secrecy::SecretString;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use drive_archive::archive::Archive;
use drive_archive::catalog::{Catalog, KeyRing, Node, NodeKind};
use drive_archive::history::{BranchSelector, History};
use drive_archive::kit::{self, Kit, KitFile};
use drive_archive::model::{Checkpoint, ManifestSecret};
use drive_archive::source::{LocalDir, Source};
use drive_archive::{ArchiveError, Digest, ErrorKind};

use outcome::{Outcome, Outcomes};

/// The options that every command shares.
#[derive(Clone, Debug, Default)]
pub struct CommonOptions {
    pub key_file: PathBuf,
    pub passphrase_file: Option<PathBuf>,
    pub sources: Vec<String>,
    pub branch: Option<String>,
    pub revision: Option<u64>,
    pub checkpoint: Option<PathBuf>,
    pub include_system: bool,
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
}

pub fn kind_outcome(kind: ErrorKind) -> Outcome {
    match kind {
        ErrorKind::WrongKey => Outcome::WrongKey,
        ErrorKind::Access => Outcome::InsufficientAccess,
        ErrorKind::Unsupported => Outcome::UnsupportedFormat,
        ErrorKind::Missing => Outcome::MissingObjects,
        ErrorKind::Authentication | ErrorKind::Malformed => Outcome::DamagedCiphertext,
        ErrorKind::Invalid => Outcome::ConflictingHistories,
    }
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
            protected
                .unlock(passphrase)
                .map_err(|e| (Outcome::WrongKey, e.message))
        }
    }
}

/// Opens every source. Local directories are read directly.
pub fn open_sources(specs: &[String]) -> Result<Vec<Box<dyn Source>>, (Outcome, String)> {
    if specs.is_empty() {
        return Err((Outcome::Usage, "give at least one --source".into()));
    }
    let mut out: Vec<Box<dyn Source>> = Vec::new();
    for spec in specs {
        if spec.starts_with("s3://") {
            return Err((
                Outcome::Usage,
                format!("{spec}: S3 sources are not in this reader release; copy the root to a local directory, or use a later release"),
            ));
        }
        match LocalDir::open(spec) {
            Ok(dir) => out.push(Box::new(dir)),
            Err(e) => return Err((Outcome::InsufficientAccess, e.message)),
        }
    }
    Ok(out)
}

/// Discovers and verifies the vault of the kit across the sources, and
/// replays its catalog.
pub fn open(opts: &CommonOptions) -> Result<Opened, Outcomes> {
    let mut outcomes = Outcomes::default();
    let fail = |o: Outcome, m: String| {
        let mut outs = Outcomes::default();
        outs.add(o, m);
        outs
    };
    let kit =
        read_kit(&opts.key_file, opts.passphrase_file.as_deref()).map_err(|(o, m)| fail(o, m))?;
    let sources = open_sources(&opts.sources).map_err(|(o, m)| fail(o, m))?;
    let archive = match Archive::load(sources, kit.vault_id, &kit.trust_anchor) {
        Ok(a) => a,
        Err(f) => {
            let mut outs = Outcomes::default();
            for p in &f.problems {
                if p.kind == ErrorKind::Unsupported {
                    outs.add(
                        Outcome::UnsupportedFormat,
                        format!("{}: {}", p.key, p.message),
                    );
                }
            }
            outs.add(kind_outcome(f.error.kind), f.error.message);
            return Err(outs);
        }
    };
    let pinned = archive.bootstrap.recovery_recipient.clone();
    for p in &archive.problems {
        if p.kind == ErrorKind::Unsupported {
            outcomes.add(
                Outcome::UnsupportedFormat,
                format!("{} in {}: {}", p.key, p.source, p.message),
            );
        }
        if p.kind == ErrorKind::Access {
            outcomes.add(
                Outcome::InsufficientAccess,
                format!("{}: {}", p.source, p.message),
            );
        }
    }

    let selector = match &opts.branch {
        Some(prefix) => BranchSelector::Digest(prefix.clone()),
        None => BranchSelector::None,
    };
    let history = archive.history(&selector);

    // The kit must open its recovery epoch: its recipient is the one that
    // the history pins for that epoch.
    let state = history
        .head()
        .map(|h| &h.state)
        .unwrap_or(&history.nodes[0].state);
    let kit_recipient = kit.recovery_identity.recipient().text();
    let epoch_pin = state.recovery_pins.get(&kit.recovery_epoch).cloned().or(
        if kit.recovery_epoch == archive.bootstrap.recovery_epoch {
            Some(pinned)
        } else {
            None
        },
    );
    if epoch_pin.as_deref() != Some(kit_recipient.as_str()) {
        outcomes.add(
            Outcome::WrongKey,
            format!(
                "the kit does not open recovery epoch {} of this vault",
                kit.recovery_epoch
            ),
        );
        return Err(outcomes);
    }

    if history.unresolved_fork {
        let branches: Vec<String> = history
            .branches
            .iter()
            .filter(|b| !b.abandoned)
            .map(|b| {
                format!(
                    "revision {} ({}) from revision {}",
                    b.head_number,
                    b.head_digest.short(),
                    b.fork_point
                )
            })
            .collect();
        outcomes.add(
            Outcome::ConflictingHistories,
            format!(
                "the history forks into {}; select one with --branch <digest prefix>",
                branches.join(" and ")
            ),
        );
    }
    if history.chain.is_empty() && !history.unresolved_fork {
        outcomes.add(
            Outcome::MissingRevision,
            "no revision after the bootstrap verifies",
        );
    }
    if history.has_gap() {
        outcomes.add(
            Outcome::MissingRevision,
            format!(
                "records name revision {}, but the history verifies only to revision {}",
                history.highest_found,
                history
                    .branches
                    .iter()
                    .map(|b| b.head_number)
                    .max()
                    .unwrap_or(0)
            ),
        );
    }
    for r in &history.rejected {
        let o = match r.kind {
            ErrorKind::Unsupported => Outcome::UnsupportedFormat,
            _ => Outcome::DamagedCiphertext,
        };
        // A rejected record matters only when no valid record replaces it.
        let replaced = history.nodes.iter().any(|n| n.number == r.number);
        if !replaced {
            outcomes.add(
                o,
                format!(
                    "revision {} ({}) does not verify: {}",
                    r.number,
                    r.digest.short(),
                    r.reason
                ),
            );
        }
    }

    let mut keyring = KeyRing::default();
    keyring
        .recovery
        .push((kit.recovery_epoch, kit.recovery_identity.clone_identity()));
    if let Some(upto) = opts.revision {
        if upto > history.head_number() {
            outcomes.add(
                Outcome::MissingRevision,
                format!(
                    "revision {upto} is not in the verified history (head {})",
                    history.head_number()
                ),
            );
        }
    }
    let (catalog, stop) = archive.catalog(&history, &keyring, opts.revision);
    if let Some(stop) = stop {
        let o = match stop.error.kind {
            ErrorKind::WrongKey => Outcome::WrongKey,
            ErrorKind::Unsupported => Outcome::UnsupportedFormat,
            ErrorKind::Invalid => Outcome::MissingRevision,
            _ => Outcome::DamagedCiphertext,
        };
        outcomes.add(
            o,
            format!(
                "history stops before revision {}: {}",
                stop.revision, stop.error.message
            ),
        );
    }

    let freshness = freshness(
        &archive,
        &history,
        opts.checkpoint.as_deref(),
        &mut outcomes,
    );
    Ok(Opened {
        kit,
        archive,
        history,
        catalog,
        keyring,
        freshness,
        outcomes,
    })
}

/// The freshness claim: the latest visible verified revision, unless a
/// checkpoint with enough witness cosignatures proves more.
fn freshness(
    archive: &Archive,
    history: &History,
    checkpoint: Option<&Path>,
    outcomes: &mut Outcomes,
) -> String {
    let head = history.head_number();
    let basic = format!(
        "latest visible verified revision {head} in the given sources; freshness unverified"
    );
    let Some(path) = checkpoint else { return basic };
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            outcomes.add(
                Outcome::Usage,
                format!("cannot read the checkpoint {}: {e}", path.display()),
            );
            return basic;
        }
    };
    let opened = match Checkpoint::open(&bytes) {
        Ok(c) => c,
        Err(e) => {
            outcomes.add(
                Outcome::DamagedCiphertext,
                format!("the checkpoint does not verify: {e}"),
            );
            return basic;
        }
    };
    let c = &opened.checkpoint;
    if c.vault_id != archive.bootstrap.vault_id {
        outcomes.add(
            Outcome::ConflictingHistories,
            "the checkpoint names another vault",
        );
        return basic;
    }
    // The checkpoint signer must be an owner device of this history.
    let state = history
        .head()
        .map(|h| &h.state)
        .unwrap_or(&history.nodes[0].state);
    let signer_ok = state.grants.values().any(|g| {
        g.grant.device_id == c.signer_device
            && g.grant.device_signing_key == opened.signer_key
            && g.grant.capabilities & drive_archive::model::caps::MANAGE != 0
    });
    if !signer_ok {
        outcomes.add(
            Outcome::DamagedCiphertext,
            "the checkpoint is not signed by an owner device of this vault",
        );
        return basic;
    }
    if c.number > head {
        outcomes.add(
            Outcome::MissingRevision,
            format!(
                "a checkpoint signed at {} shows revision {}, but the sources hold only revision {head}: they lag or replay an old head",
                kit::format_time(c.time),
                c.number
            ),
        );
        return basic;
    }
    let on_chain = history
        .chain
        .iter()
        .map(|&i| &history.nodes[i])
        .find(|n| n.number == c.number);
    if on_chain.map(|n| n.digest) != Some(c.digest) {
        outcomes.add(
            Outcome::ConflictingHistories,
            format!(
                "the checkpoint names another revision {} than the verified history",
                c.number
            ),
        );
        return basic;
    }
    let witnesses = &state.witness_keys;
    let k = opened
        .cosigners
        .iter()
        .filter(|key| witnesses.contains(key))
        .count() as u64;
    let n = witnesses.len() as u64;
    match state.witness_policy {
        Some((_, t)) if k >= t && t > 0 => format!(
            "verified current as of revision {}, cosigned by {k} of {n} at {}{}",
            c.number,
            kit::format_time(c.time),
            if head > c.number { format!("; revision {head} is newer and verified") } else { String::new() }
        ),
        _ => format!(
            "checkpoint of revision {} at {} has {k} of {n} witness cosignatures; freshness unverified; {basic}",
            c.number,
            kit::format_time(c.time)
        ),
    }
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
        println!("  damaged copy {} in {}: {}", p.key, p.source, p.message);
    }
    for anomaly in &o.catalog.anomalies {
        println!("  catalog anomaly: {anomaly}");
    }
}

// ---------------------------------------------------------------------------
// list

fn manifest_secret(
    o: &Opened,
    digest: &Digest,
    committed_at: u64,
) -> Result<ManifestSecret, ArchiveError> {
    let m = o.archive.manifest(digest, &o.history, committed_at)?;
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
    list_folder(o, root, 1, include_system, false);
    let trashed: Vec<&Node> = o
        .catalog
        .nodes
        .values()
        .filter(|n| n.trashed.is_some() && !n.purged)
        .collect();
    if !trashed.is_empty() {
        println!("trash");
        for n in trashed {
            let t = n.trashed.as_ref().expect("trashed");
            println!(
                "  {}{}  (from {}, trashed at revision {})",
                n.name_text(),
                if n.kind == NodeKind::Folder { "/" } else { "" },
                o.catalog.display_path(t.original_parent),
                t.revision
            );
            if n.kind == NodeKind::Folder {
                list_folder(o, n.id, 2, include_system, true);
            }
        }
    }
}

fn list_folder(
    o: &Opened,
    folder: drive_archive::Id,
    depth: usize,
    include_system: bool,
    inside_trash: bool,
) {
    let indent = "  ".repeat(depth);
    for n in o.catalog.children(folder) {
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
                println!("{indent}{}/{marker}", n.name_text());
                list_folder(o, n.id, depth + 1, include_system, inside_trash);
            }
            NodeKind::File => {
                let current = n.current_version();
                let size = current
                    .map(
                        |v| match manifest_secret(o, &v.manifest_digest, v.revision) {
                            Ok(s) => format!("{} bytes", s.size),
                            Err(e) => format!("unreadable: {}", e.message),
                        },
                    )
                    .unwrap_or_default();
                println!(
                    "{indent}{}  ({size}, revision {}){marker}",
                    n.name_text(),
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
        Some(p) => Some(o.catalog.lookup(p).ok_or_else(|| {
            format!("{p} is not in the vault at revision {}", o.catalog.revision)
        })?),
        None => None,
    };
    let mut out = Vec::new();
    for n in o.catalog.nodes.values() {
        if n.kind != NodeKind::File || n.purged {
            continue;
        }
        if n.is_system() && !include_system {
            continue;
        }
        if !include_system
            && o.catalog
                .nodes
                .values()
                .any(|s| s.is_system() && o.catalog.is_ancestor_or_self(s.id, n.id))
        {
            continue;
        }
        if let Some(s) = scope {
            if !o.catalog.is_ancestor_or_self(s, n.id) {
                continue;
            }
        }
        for v in &n.versions {
            if !v.purged {
                out.push((n, v));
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
    let (mut ok_objects, mut missing, mut damaged, mut ok_versions) =
        (0usize, 0usize, 0usize, 0usize);
    let mut damaged_copies: BTreeMap<String, usize> = BTreeMap::new();
    for (node, v) in &versions {
        let label = format!(
            "{} (revision {})",
            o.catalog.display_path(node.id),
            v.revision
        );
        let m = match o
            .archive
            .manifest(&v.manifest_digest, &o.history, v.revision)
        {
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
            match fetch.bytes {
                Some(bytes) => {
                    ok_objects += 1;
                    if full {
                        match Archive::open_segment(&bytes, seg, s, &key) {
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
                None if fetch.damaged.is_empty() => {
                    version_ok = false;
                    missing += 1;
                    out.add(
                        Outcome::MissingObjects,
                        format!("{label}: segment object {} is in no source", seg.object_id),
                    );
                }
                None => {
                    version_ok = false;
                    damaged += 1;
                    out.add(
                        Outcome::DamagedCiphertext,
                        format!(
                            "{label}: segment object {} fails authentication in every source: {}",
                            seg.object_id, fetch.damaged[0].1
                        ),
                    );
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
        if version_ok {
            ok_versions += 1;
        }
    }
    println!(
        "verified {ok_versions} of {} versions; {ok_objects} objects authenticate, {missing} missing, {damaged} damaged{}",
        versions.len(),
        if full { "; every byte read and checked" } else { "" }
    );
    for (source, count) in damaged_copies {
        println!("  {count} damaged copies in {source}");
    }
    out
}

// ---------------------------------------------------------------------------
// export-catalog

pub fn export_catalog(o: &Opened, output: &Path, include_system: bool) -> Result<usize, String> {
    use serde_json::json;
    let mut nodes = Vec::new();
    for n in o.catalog.nodes.values() {
        if Some(n.id) == o.catalog.root || (n.is_system() && !include_system) {
            continue;
        }
        let versions: Vec<_> = n
            .versions
            .iter()
            .map(|v| {
                let secret = manifest_secret(o, &v.manifest_digest, v.revision).ok();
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
