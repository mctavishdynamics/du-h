//! Native uploads: listing files on disk for the core's upload plan, and
//! reading them with a check that they did not change while read.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use drive_archive::ArchiveError;
use drive_client::{plan_listing, ListedEntry, Session, StagedVersion, UploadReport};

use crate::Result;

/// One entry that preflight skips.
#[derive(Clone, Debug)]
pub struct PreflightIssue {
    pub path: PathBuf,
    pub reason: String,
}

/// The report of one native upload.
#[derive(Clone, Debug, Default)]
pub struct NativeReport {
    pub files: usize,
    pub folders: usize,
    pub new_versions: usize,
    pub bytes: u64,
    pub skipped: Vec<PreflightIssue>,
    pub revision: u64,
}

impl NativeReport {
    fn from(r: UploadReport, skipped: Vec<PreflightIssue>) -> Self {
        Self {
            files: r.files,
            folders: r.folders,
            new_versions: r.new_versions,
            bytes: r.bytes,
            skipped,
            revision: r.revision,
        }
    }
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

/// Native uploads on a session.
pub trait NativeUpload {
    /// Encrypts one source file as a staged version and checks that the
    /// source did not change while it was read.
    fn stage_file(&self, path: &Path) -> Result<StagedVersion>;
    /// Uploads a file or a folder tree into the vault folder `dest`.
    fn upload(&mut self, source: &Path, dest: &str) -> Result<NativeReport>;
}

impl NativeUpload for Session {
    fn stage_file(&self, path: &Path) -> Result<StagedVersion> {
        let before = fs::symlink_metadata(path)
            .map_err(|e| ArchiveError::access(format!("cannot read {}: {e}", path.display())))?;
        let mut file = fs::File::open(path)
            .map_err(|e| ArchiveError::access(format!("cannot read {}: {e}", path.display())))?;
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let staged = self.stage_stream(&mut file, before.len(), mtime_ns(&before), name)?;
        let after = fs::symlink_metadata(path)
            .map_err(|e| ArchiveError::access(format!("cannot read {}: {e}", path.display())))?;
        if after.len() != before.len() || mtime_ns(&after) != mtime_ns(&before) {
            return Err(ArchiveError::invalid(format!(
                "{} changed while it was read; upload it again when it is stable",
                path.display()
            )));
        }
        Ok(staged)
    }

    fn upload(&mut self, source: &Path, dest: &str) -> Result<NativeReport> {
        let mut listing = Vec::new();
        let mut paths = Vec::new();
        let mut skipped = Vec::new();
        preflight(source, &mut listing, &mut paths, &mut skipped)?;
        if listing.is_empty() {
            return Err(ArchiveError::invalid("nothing to upload"));
        }
        let plan = plan_listing(&listing, |e| {
            let i = listing
                .iter()
                .position(|l| std::ptr::eq(l, e))
                .expect("entry of the listing");
            paths[i].display().to_string()
        })?;
        let mut next = 0;
        let report = self.upload_plan(dest, &plan, &mut |s, entry| {
            // The plan keeps the listing order.
            while plan[next].path != entry.path {
                next += 1;
            }
            s.stage_file(&paths[next])
        })?;
        Ok(NativeReport::from(report, skipped))
    }
}

/// Lists the source tree, parents before children. Symbolic links are
/// skipped and never followed.
fn preflight(
    root: &Path,
    listing: &mut Vec<ListedEntry>,
    paths: &mut Vec<PathBuf>,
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
    let name = raw_name(root)?;
    listing.push(ListedEntry {
        path: vec![name.clone()],
        is_dir: meta.is_dir(),
        len: meta.len(),
        mtime_ns: mtime_ns(&meta),
    });
    paths.push(root.into());
    if meta.is_dir() {
        walk(root, &[name], listing, paths, skipped)?;
    }
    Ok(())
}

fn walk(
    dir: &Path,
    at: &[Vec<u8>],
    listing: &mut Vec<ListedEntry>,
    paths: &mut Vec<PathBuf>,
    skipped: &mut Vec<PreflightIssue>,
) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| ArchiveError::access(format!("cannot list {}: {e}", dir.display())))?
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| ArchiveError::access(e.to_string()))?;
    entries.sort_by_key(|e| e.file_name());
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
        let mut child = at.to_vec();
        child.push(raw_name(&path)?);
        listing.push(ListedEntry {
            path: child.clone(),
            is_dir: meta.is_dir(),
            len: meta.len(),
            mtime_ns: mtime_ns(&meta),
        });
        paths.push(path.clone());
        if meta.is_dir() {
            walk(&path, &child, listing, paths, skipped)?;
        }
    }
    Ok(())
}

fn raw_name(path: &Path) -> Result<Vec<u8>> {
    let raw = path
        .file_name()
        .ok_or_else(|| ArchiveError::invalid(format!("{} has no name", path.display())))?;
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(raw).to_vec();
    #[cfg(not(unix))]
    let bytes = raw.to_string_lossy().as_bytes().to_vec();
    Ok(bytes)
}
