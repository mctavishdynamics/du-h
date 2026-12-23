//! Upload staging: encryption into segments, manifests, and the plan of an
//! upload that becomes one revision. Listing the source is the platform's
//! part; the names, the collision rules and the operations are here.

use std::io::Read;

use drive_archive::catalog::NodeKind;
use drive_archive::crypto::{self, Identity};
use drive_archive::model::{
    self, segment_record, Envelope, Manifest, ManifestSecret, OpKind, Operation, RecipientKind,
    SegmentRef, SegmentSecret,
};
use drive_archive::{names, ArchiveError, Digest, Id};

use crate::{Result, Session, StagedVersion};

/// The report of one upload.
#[derive(Clone, Debug, Default)]
pub struct UploadReport {
    pub files: usize,
    pub folders: usize,
    pub new_versions: usize,
    pub bytes: u64,
    pub revision: u64,
}

/// One entry that the platform listed: its path below the destination as
/// raw name components, parents before children.
#[derive(Clone, Debug)]
pub struct ListedEntry {
    pub path: Vec<Vec<u8>>,
    pub is_dir: bool,
    pub len: u64,
    pub mtime_ns: i64,
}

/// One checked entry of an upload plan.
#[derive(Clone, Debug)]
pub struct PlanEntry {
    /// The checked names from the destination down to the entry.
    pub path: Vec<String>,
    pub is_dir: bool,
    pub len: u64,
    pub mtime_ns: i64,
    /// Names of the entry's siblings in the same source folder, which may
    /// share its collision key.
    pub siblings: Vec<Vec<u8>>,
}

impl PlanEntry {
    pub fn name(&self) -> &str {
        self.path.last().expect("a plan entry has a name")
    }
}

/// Checks a listing against the vault name rules. A name that breaks them
/// stops the upload, so that nothing is renamed silently. `display` names
/// an entry in the error, as the platform shows it.
pub fn plan_listing(
    listing: &[ListedEntry],
    display: impl Fn(&ListedEntry) -> String,
) -> Result<Vec<PlanEntry>> {
    let mut plan: Vec<PlanEntry> = Vec::with_capacity(listing.len());
    for entry in listing {
        let Some((last, parent)) = entry.path.split_last() else {
            return Err(ArchiveError::invalid("an upload entry has no name"));
        };
        let name = names::check(last).map(str::to_string).map_err(|p| {
            ArchiveError::invalid(format!(
                "preflight: {} cannot be uploaded: {}; rename or skip it",
                display(entry),
                p.text()
            ))
        })?;
        let mut path: Vec<String> = Vec::with_capacity(entry.path.len());
        if !parent.is_empty() {
            let parent_entry = plan
                .iter()
                .find(|p| {
                    p.is_dir
                        && p.path.len() == parent.len()
                        && p.path
                            .iter()
                            .zip(parent)
                            .all(|(a, b)| a.as_bytes() == b.as_slice())
                })
                .ok_or_else(|| {
                    ArchiveError::invalid(format!("{} is listed before its folder", display(entry)))
                })?;
            path.extend(parent_entry.path.iter().cloned());
        }
        path.push(name);
        if plan.iter().any(|p| p.path == path) {
            return Err(ArchiveError::invalid(format!(
                "{} is listed twice",
                display(entry)
            )));
        }
        plan.push(PlanEntry {
            path,
            is_dir: entry.is_dir,
            len: entry.len,
            mtime_ns: entry.mtime_ns,
            siblings: Vec::new(),
        });
    }
    // Siblings: the other entries with the same parent.
    for i in 0..plan.len() {
        let parent = &plan[i].path[..plan[i].path.len() - 1];
        let siblings = plan
            .iter()
            .enumerate()
            .filter(|(j, p)| *j != i && &p.path[..p.path.len() - 1] == parent)
            .map(|(_, p)| p.name().as_bytes().to_vec())
            .collect();
        plan[i].siblings = siblings;
    }
    Ok(plan)
}

/// One sealed segment: its object, its public reference and the secret
/// part that the manifest keeps.
pub struct SealedSegment {
    pub object: Vec<u8>,
    pub reference: SegmentRef,
    pub secret: SegmentSecret,
}

/// Seals one segment of plaintext with one fresh encryption operation for
/// the version key, under a new object identifier.
pub fn seal_segment(version_key: &Identity, plain: &[u8]) -> SealedSegment {
    let object = segment_record(&crypto::seal(plain, &[&version_key.recipient()]));
    SealedSegment {
        reference: SegmentRef {
            object_id: Id::random(),
            ciphertext_length: object.len() as u64,
            ciphertext_digest: Digest::of(&object),
        },
        secret: SegmentSecret {
            plaintext_length: plain.len() as u64,
            plaintext_digest: Digest::of(plain),
        },
        object,
    }
}

/// The hashes that one ordered pass over a source computes.
#[derive(Clone, Debug)]
pub struct SourceHashes {
    pub size: u64,
    pub file_digest: Digest,
    pub window_hashes: Vec<u8>,
}

/// Computes the whole-file digest and the window hashes in one pass.
pub struct SourceHasher {
    whole: blake3::Hasher,
    windows: WindowHasher,
    size: u64,
}

impl SourceHasher {
    pub fn new(window_bytes: u64) -> Self {
        Self {
            whole: blake3::Hasher::new(),
            windows: WindowHasher::new(window_bytes),
            size: 0,
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.whole.update(data);
        self.windows.update(data);
        self.size += data.len() as u64;
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn finish(self) -> SourceHashes {
        SourceHashes {
            size: self.size,
            file_digest: Digest(*self.whole.finalize().as_bytes()),
            window_hashes: self.windows.finish(),
        }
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

/// The content type that the manifest records for a name.
pub fn content_type(name: &str) -> &'static str {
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
        self.stage_reader(&mut &data[..], data.len() as u64, mtime_ns, name_hint)
    }

    /// Encrypts everything that `input` yields as a staged version. `len`
    /// is the size of the source when the upload started; a source that
    /// yields another size changed during the upload.
    pub fn stage_stream(
        &self,
        input: &mut dyn Read,
        len: u64,
        mtime_ns: i64,
        name_hint: &str,
    ) -> Result<StagedVersion> {
        self.stage_reader(input, len, mtime_ns, name_hint)
    }

    /// The largest object length of each segment of a source of `len`
    /// bytes.
    pub fn segment_bounds(&self, len: u64) -> Vec<u64> {
        let seg = self.segment_bytes as u64;
        let count = len.div_ceil(seg);
        (0..count)
            .map(|i| model::segment_object_bound(len.saturating_sub(i * seg).min(seg)))
            .collect()
    }

    fn stage_reader(
        &self,
        input: &mut dyn Read,
        len: u64,
        mtime_ns: i64,
        name_hint: &str,
    ) -> Result<StagedVersion> {
        let vault = self.state.vault();
        let bounds = self.segment_bounds(len);
        let mut upload = self.store.begin_version(vault, &bounds)?;
        let version_key = Identity::generate();
        let mut segments = Vec::new();
        let mut secrets = Vec::new();
        let mut hasher = SourceHasher::new(self.window_bytes);
        let mut buf = vec![0u8; self.segment_bytes];
        loop {
            let n = read_full(input, &mut buf)?;
            if n == 0 {
                break;
            }
            let plain = &buf[..n];
            hasher.update(plain);
            if hasher.size() > len {
                return Err(ArchiveError::invalid(
                    "source changed: it grew while it was read; restart as a new version",
                ));
            }
            let sealed = seal_segment(&version_key, plain);
            upload.put_segment(
                segments.len() as u64,
                sealed.reference.object_id,
                &sealed.object,
            )?;
            segments.push(sealed.reference);
            secrets.push(sealed.secret);
            if n < buf.len() {
                break;
            }
        }
        if hasher.size() != len {
            return Err(ArchiveError::invalid(
                "source changed: its size changed while it was read; restart as a new version",
            ));
        }
        let version_id = Id::random();
        let (bytes, digest) = self.build_manifest(
            &version_key,
            version_id,
            segments,
            secrets,
            hasher.finish(),
            mtime_ns,
            name_hint,
        )?;
        upload.put_manifest(&bytes)?;
        Ok(StagedVersion {
            version_id,
            manifest_digest: digest,
        })
    }

    /// Builds and signs the manifest of a version from its segments and
    /// the hashes of one ordered pass over the source.
    #[allow(clippy::too_many_arguments)]
    pub fn build_manifest(
        &self,
        version_key: &Identity,
        version_id: Id,
        segments: Vec<SegmentRef>,
        secrets: Vec<SegmentSecret>,
        hashes: SourceHashes,
        mtime_ns: i64,
        name_hint: &str,
    ) -> Result<(Vec<u8>, Digest)> {
        if segments.len() != secrets.len() {
            return Err(ArchiveError::invalid(
                "segments and their secrets differ in count",
            ));
        }
        let secret = ManifestSecret {
            segments: secrets,
            size: hashes.size,
            file_digest: hashes.file_digest,
            window_bytes: self.window_bytes,
            window_hashes: hashes.window_hashes,
            mtime_ns,
            content_type: content_type(name_hint).to_string(),
        };
        let mut key_envelopes = vec![Envelope::wrap(
            version_key,
            RecipientKind::ScopeAccess,
            self.state.access_epoch,
            &self.keys.scope_access.recipient(),
        )];
        // While a recovery key is being replaced, both kits open what is new.
        for (epoch, recipient) in &self.recovery {
            key_envelopes.push(Envelope::wrap(
                version_key,
                RecipientKind::Recovery,
                *epoch,
                &crypto::Recipient::parse(recipient)?,
            ));
        }
        let recovery_epoch = self
            .recovery
            .last()
            .map_or(self.state.recovery_epoch, |r| r.0);
        let manifest = Manifest {
            vault_id: self.state.vault(),
            version_id,
            signer_device: self.state.device(),
            scope_id: self.state.scope(),
            access_epoch: self.state.access_epoch,
            recovery_epoch,
            segments,
            key_envelopes,
            algorithms: crypto::ALGORITHMS.into(),
            secret: crypto::seal(&secret.encode(), &[&version_key.recipient()]),
        };
        let bytes = manifest.seal(&self.keys.device);
        let digest = Digest::of(&bytes);
        Ok((bytes, digest))
    }

    /// Turns a checked plan into one revision below the vault folder
    /// `dest`. `stage` encrypts the file of a plan entry. A file whose name
    /// equals a file in the destination becomes its new version; a folder
    /// that exists is merged.
    pub fn upload_plan(
        &mut self,
        dest: &str,
        plan: &[PlanEntry],
        stage: &mut dyn FnMut(&Session, &PlanEntry) -> Result<StagedVersion>,
    ) -> Result<UploadReport> {
        let parent = self.resolve(dest)?;
        if plan.is_empty() {
            return Err(ArchiveError::invalid("nothing to upload"));
        }
        let mut report = UploadReport::default();
        let mut ops = Vec::new();
        let mut staged = Vec::new();
        // Node identifiers of folders of this upload, by plan path.
        let mut folders: Vec<(&[String], Id)> = Vec::new();
        // Folders that this upload creates, which have no earlier children.
        let mut new_folders: Vec<Id> = Vec::new();
        for entry in plan {
            let parent_path = &entry.path[..entry.path.len() - 1];
            let parent_id = if parent_path.is_empty() {
                parent
            } else {
                folders
                    .iter()
                    .find(|(p, _)| *p == parent_path)
                    .map(|(_, id)| *id)
                    .ok_or_else(|| ArchiveError::invalid("an upload entry precedes its folder"))?
            };
            let name = entry.name().as_bytes().to_vec();
            let is_new_parent = new_folders.contains(&parent_id);
            let existing = if is_new_parent {
                None
            } else {
                self.child_map(parent_id).get(&name).copied()
            };
            if entry.is_dir {
                if let Some(id) = existing {
                    if self.catalog.nodes[&id].kind != NodeKind::Folder {
                        return Err(ArchiveError::invalid(format!(
                            "{} exists in the vault as a file",
                            entry.name()
                        )));
                    }
                    folders.push((&entry.path, id));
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
                folders.push((&entry.path, id));
                report.folders += 1;
            } else {
                if let Some(id) = existing {
                    if self.catalog.nodes[&id].kind != NodeKind::File {
                        return Err(ArchiveError::invalid(format!(
                            "{} exists in the vault as a folder",
                            entry.name()
                        )));
                    }
                } else if !is_new_parent {
                    self.check_name(parent_id, &name, None, &entry.siblings)?;
                }
                let version = stage(self, entry)?;
                report.bytes += entry.len;
                match existing {
                    Some(id) => {
                        let mut op = Operation::new(OpKind::AddVersion, id);
                        op.version_id = Some(version.version_id);
                        op.manifest_digest = Some(version.manifest_digest);
                        ops.push(op);
                        report.new_versions += 1;
                    }
                    None => {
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
