//! Uploads: preflight, encryption into segments, manifests and the revision
//! that commits them.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use drive_archive::crypto::{self, Identity};
use drive_archive::model::{
    segment_record, Envelope, Manifest, ManifestSecret, OpKind, Operation, RecipientKind,
    SegmentRef, SegmentSecret,
};
use drive_archive::{layout, names, ArchiveError, Digest, Id};

use crate::{Result, Session, StagedVersion};

/// One entry that preflight refuses or skips.
#[derive(Clone, Debug)]
pub struct PreflightIssue {
    pub path: PathBuf,
    pub reason: String,
}

/// The report of one upload.
#[derive(Clone, Debug, Default)]
pub struct UploadReport {
    pub files: usize,
    pub folders: usize,
    pub new_versions: usize,
    pub bytes: u64,
    pub skipped: Vec<PreflightIssue>,
    pub revision: u64,
}

/// A source file as it was before reading.
struct SourceState {
    len: u64,
    mtime_ns: i64,
}

fn source_state(path: &Path) -> Result<SourceState> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| ArchiveError::access(format!("cannot read {}: {e}", path.display())))?;
    Ok(SourceState {
        len: meta.len(),
        mtime_ns: mtime_ns(&meta),
    })
}

pub fn mtime_ns(meta: &fs::Metadata) -> i64 {
    match meta.modified() {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_nanos().min(i64::MAX as u128) as i64,
            Err(e) => -(e.duration().as_nanos().min(i64::MAX as u128) as i64),
        },
        Err(_) => 0,
    }
}

/// Feeds plaintext and emits one BLAKE3 digest per window.
struct WindowHasher {
    window: u64,
    filled: u64,
    hasher: blake3::Hasher,
    out: Vec<u8>,
}

impl WindowHasher {
    fn new(window: u64) -> Self {
        Self {
            window,
            filled: 0,
            hasher: blake3::Hasher::new(),
            out: Vec::new(),
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let take = ((self.window - self.filled) as usize).min(data.len());
            self.hasher.update(&data[..take]);
            self.filled += take as u64;
            data = &data[take..];
            if self.filled == self.window {
                self.out
                    .extend_from_slice(self.hasher.finalize().as_bytes());
                self.hasher = blake3::Hasher::new();
                self.filled = 0;
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.filled > 0 {
            self.out
                .extend_from_slice(self.hasher.finalize().as_bytes());
        }
        self.out
    }
}

fn content_type(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "pdf" => "application/pdf",
        "txt" | "md" => "text/plain",
        _ => "",
    }
}

impl Session {
    /// Encrypts bytes as a new staged version. Fixtures and the probe use
    /// it; files use [`Session::stage_file`].
    pub fn stage_bytes(
        &self,
        data: &[u8],
        mtime_ns: i64,
        name_hint: &str,
    ) -> Result<StagedVersion> {
        self.stage_reader(&mut &data[..], mtime_ns, name_hint)
    }

    /// Encrypts one source file as a staged version and checks that the
    /// source did not change while it was read.
    pub fn stage_file(&self, path: &Path) -> Result<StagedVersion> {
        let before = source_state(path)?;
        let mut file = fs::File::open(path)
            .map_err(|e| ArchiveError::access(format!("cannot read {}: {e}", path.display())))?;
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let staged = self.stage_reader(&mut file, before.mtime_ns, name)?;
        let after = source_state(path)?;
        if after.len != before.len || after.mtime_ns != before.mtime_ns {
            return Err(ArchiveError::invalid(format!(
                "{} changed while it was read; upload it again when it is stable",
                path.display()
            )));
        }
        Ok(staged)
    }

    fn stage_reader(
        &self,
        input: &mut dyn Read,
        mtime_ns: i64,
        name_hint: &str,
    ) -> Result<StagedVersion> {
        let vault = self.state.vault();
        let version_key = Identity::generate();
        let version_recipient = version_key.recipient();
        let mut segments = Vec::new();
        let mut secrets = Vec::new();
        let mut whole = blake3::Hasher::new();
        let mut windows = WindowHasher::new(self.window_bytes);
        let mut size = 0u64;
        let mut buf = vec![0u8; self.segment_bytes];
        loop {
            let n = read_full(input, &mut buf)?;
            if n == 0 {
                break;
            }
            let plain = &buf[..n];
            whole.update(plain);
            windows.update(plain);
            size += n as u64;
            // One fresh encryption operation and a new object key for each
            // segment.
            let object = segment_record(&crypto::seal(plain, &[&version_recipient]));
            let object_id = Id::random();
            self.store
                .put(&layout::object_key(&vault, &object_id), &object)?;
            segments.push(SegmentRef {
                object_id,
                ciphertext_length: object.len() as u64,
                ciphertext_digest: Digest::of(&object),
            });
            secrets.push(SegmentSecret {
                plaintext_length: n as u64,
                plaintext_digest: Digest::of(plain),
            });
            if n < buf.len() {
                break;
            }
        }
        let secret = ManifestSecret {
            segments: secrets,
            size,
            file_digest: Digest(*whole.finalize().as_bytes()),
            window_bytes: self.window_bytes,
            window_hashes: windows.finish(),
            mtime_ns,
            content_type: content_type(name_hint).to_string(),
        };
        let recovery = crypto::Recipient::parse(&self.state.recovery_recipient)?;
        let version_id = Id::random();
        let manifest = Manifest {
            vault_id: vault,
            version_id,
            signer_device: self.state.device(),
            scope_id: self.state.scope(),
            access_epoch: self.state.access_epoch,
            recovery_epoch: self.state.recovery_epoch,
            segments,
            key_envelopes: vec![
                Envelope::wrap(
                    &version_key,
                    RecipientKind::ScopeAccess,
                    self.state.access_epoch,
                    &self.keys.scope_access.recipient(),
                ),
                Envelope::wrap(
                    &version_key,
                    RecipientKind::Recovery,
                    self.state.recovery_epoch,
                    &recovery,
                ),
            ],
            algorithms: crypto::ALGORITHMS.into(),
            secret: crypto::seal(&secret.encode(), &[&version_recipient]),
        };
        let bytes = manifest.seal(&self.keys.device);
        let digest = Digest::of(&bytes);
        self.store.put(&layout::new_record_key(&vault), &bytes)?;
        Ok(StagedVersion {
            version_id,
            manifest_digest: digest,
        })
    }

    /// Uploads a file or a folder tree into the vault folder `dest`. A file
    /// whose name equals a file in the destination becomes its new version.
    pub fn upload(&mut self, source: &Path, dest: &str) -> Result<UploadReport> {
        let parent = self.resolve(dest)?;
        let mut report = UploadReport::default();
        let mut plan = Vec::new();
        preflight(source, &mut plan, &mut report.skipped)?;
        if plan.is_empty() {
            return Err(ArchiveError::invalid("nothing to upload"));
        }
        let mut ops = Vec::new();
        let mut staged = Vec::new();
        // Node identifiers of folders created by this upload, by source path.
        let mut created: Vec<(PathBuf, Id)> = Vec::new();
        // Folders that this upload creates, which have no earlier children.
        let mut new_folders: Vec<Id> = Vec::new();
        for entry in &plan {
            let parent_id = match entry.path.parent().filter(|_| entry.path != source) {
                Some(p) => created
                    .iter()
                    .find(|(path, _)| path == p)
                    .map(|(_, id)| *id)
                    .unwrap_or(parent),
                None => parent,
            };
            let name = entry.name.as_bytes().to_vec();
            let is_new_parent = new_folders.contains(&parent_id);
            let existing = if is_new_parent {
                None
            } else {
                self.child_map(parent_id).get(&name).copied()
            };
            if entry.is_dir {
                if let Some(id) = existing {
                    if self.catalog.nodes[&id].kind != drive_archive::catalog::NodeKind::Folder {
                        return Err(ArchiveError::invalid(format!(
                            "{} exists in the vault as a file",
                            entry.name
                        )));
                    }
                    created.push((entry.path.clone(), id));
                    continue;
                }
                if !is_new_parent {
                    self.check_name(parent_id, &name, None, &entry.siblings)?;
                }
                let id = Id::random();
                new_folders.push(id);
                let mut op = Operation::new(OpKind::CreateFolder, id);
                op.parent_id = Some(parent_id);
                op.name = Some(name);
                op.mtime_ns = Some(entry.mtime_ns);
                ops.push(op);
                created.push((entry.path.clone(), id));
                report.folders += 1;
            } else {
                let version = self.stage_file(&entry.path)?;
                report.bytes += entry.len;
                match existing {
                    Some(id)
                        if self.catalog.nodes[&id].kind
                            == drive_archive::catalog::NodeKind::File =>
                    {
                        let mut op = Operation::new(OpKind::AddVersion, id);
                        op.version_id = Some(version.version_id);
                        op.manifest_digest = Some(version.manifest_digest);
                        ops.push(op);
                        report.new_versions += 1;
                    }
                    Some(_) => {
                        return Err(ArchiveError::invalid(format!(
                            "{} exists in the vault as a folder",
                            entry.name
                        )))
                    }
                    None => {
                        if !is_new_parent {
                            self.check_name(parent_id, &name, None, &entry.siblings)?;
                        }
                        let mut op = Operation::new(OpKind::CreateFile, Id::random());
                        op.parent_id = Some(parent_id);
                        op.name = Some(name);
                        op.version_id = Some(version.version_id);
                        op.manifest_digest = Some(version.manifest_digest);
                        ops.push(op);
                        report.files += 1;
                    }
                }
                staged.push(version);
            }
        }
        report.revision = self.commit(ops, &staged)?;
        Ok(report)
    }
}

fn read_full(input: &mut dyn Read, buf: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match input.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(ArchiveError::access(format!("cannot read the source: {e}"))),
        }
    }
    Ok(filled)
}

struct PlanEntry {
    path: PathBuf,
    name: String,
    is_dir: bool,
    len: u64,
    mtime_ns: i64,
    /// Names of the entry's siblings in the same source folder, which may
    /// share its collision key.
    siblings: Vec<Vec<u8>>,
}

/// Lists the source tree, parents before children. Symbolic links are
/// skipped and never followed. A name that breaks the vault rules stops the
/// upload, so that nothing is renamed silently.
fn preflight(
    root: &Path,
    plan: &mut Vec<PlanEntry>,
    skipped: &mut Vec<PreflightIssue>,
) -> Result<()> {
    let meta = fs::symlink_metadata(root)
        .map_err(|e| ArchiveError::access(format!("cannot read {}: {e}", root.display())))?;
    if meta.file_type().is_symlink() {
        skipped.push(PreflightIssue {
            path: root.into(),
            reason: "symbolic link, skipped".into(),
        });
        return Ok(());
    }
    let name = entry_name(root)?;
    plan.push(PlanEntry {
        path: root.into(),
        name,
        is_dir: meta.is_dir(),
        len: meta.len(),
        mtime_ns: mtime_ns(&meta),
        siblings: Vec::new(),
    });
    if meta.is_dir() {
        walk(root, plan, skipped)?;
    }
    Ok(())
}

fn walk(dir: &Path, plan: &mut Vec<PlanEntry>, skipped: &mut Vec<PreflightIssue>) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| ArchiveError::access(format!("cannot list {}: {e}", dir.display())))?
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| ArchiveError::access(e.to_string()))?;
    entries.sort_by_key(|e| e.file_name());
    let mut names_here = Vec::new();
    let mut children = Vec::new();
    for entry in entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| ArchiveError::access(e.to_string()))?;
        if meta.file_type().is_symlink() {
            skipped.push(PreflightIssue {
                path,
                reason: "symbolic link, skipped".into(),
            });
            continue;
        }
        if !meta.is_dir() && !meta.is_file() {
            skipped.push(PreflightIssue {
                path,
                reason: "not a regular file or folder, skipped".into(),
            });
            continue;
        }
        let name = entry_name(&path)?;
        names_here.push(name.as_bytes().to_vec());
        children.push((path, name, meta));
    }
    for (path, name, meta) in children {
        let siblings = names_here
            .iter()
            .filter(|n| n.as_slice() != name.as_bytes())
            .cloned()
            .collect();
        let is_dir = meta.is_dir();
        plan.push(PlanEntry {
            path: path.clone(),
            name,
            is_dir,
            len: meta.len(),
            mtime_ns: mtime_ns(&meta),
            siblings,
        });
        if is_dir {
            walk(&path, plan, skipped)?;
        }
    }
    Ok(())
}

fn entry_name(path: &Path) -> Result<String> {
    let raw = path
        .file_name()
        .ok_or_else(|| ArchiveError::invalid(format!("{} has no name", path.display())))?;
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(raw).to_vec();
    #[cfg(not(unix))]
    let bytes = raw.to_string_lossy().as_bytes().to_vec();
    names::check(&bytes).map(str::to_string).map_err(|p| {
        ArchiveError::invalid(format!(
            "preflight: {} cannot be uploaded: {}; rename or skip it",
            path.display(),
            p.text()
        ))
    })
}
