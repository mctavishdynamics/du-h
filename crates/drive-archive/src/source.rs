//! Read access to a storage root. A reader only reads.

use std::fs;
use std::io::{ErrorKind as IoKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use crate::error::{ArchiveError, Result};
use crate::Id;

/// A place in the order in which a source got its objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    /// Names the source. Another one never has the same.
    pub of: Id,
    pub count: usize,
}

/// A storage root that can be listed and read.
pub trait Source: Send + Sync {
    /// A name for reports.
    fn name(&self) -> &str;
    /// Every key below `prefix`, in byte order.
    fn list(&self, prefix: &str) -> Result<Vec<String>>;
    /// The object at `key`, or `None` when it does not exist. Objects larger
    /// than `limit` bytes are refused before they are read.
    fn get(&self, key: &str, limit: usize) -> Result<Option<Vec<u8>>>;
    /// How many reads gain by running at the same time. A source with a wait
    /// for each request says more than one.
    fn parallel(&self) -> usize {
        1
    }
    /// Every key that came after `mark`, or every key without one, and the
    /// place after them. None from a source that cannot tell, or that ever
    /// lost or changed an object since the mark: only a new list shows that.
    fn added(&self, mark: Option<Mark>) -> Option<(Vec<String>, Mark)> {
        let _ = mark;
        None
    }
}

/// A source that did not open. Every read of it is an access problem of this
/// source, and a reader goes on with the others.
pub struct Unopened {
    pub name: String,
    pub reason: String,
}

impl Source for Unopened {
    fn name(&self) -> &str {
        &self.name
    }

    fn list(&self, _prefix: &str) -> Result<Vec<String>> {
        Err(ArchiveError::access(self.reason.clone()))
    }

    fn get(&self, _key: &str, _limit: usize) -> Result<Option<Vec<u8>>> {
        Err(ArchiveError::access(self.reason.clone()))
    }
}

/// Gets `keys` with as many requests at a time as the source gains by. The
/// answers are in the order of the keys.
pub(crate) fn get_all(
    source: &dyn Source,
    keys: &[String],
    limit: usize,
) -> Vec<Result<Option<Vec<u8>>>> {
    let workers = source.parallel().min(keys.len());
    if workers <= 1 {
        return keys.iter().map(|k| source.get(k, limit)).collect();
    }
    let slots: Vec<OnceLock<_>> = keys.iter().map(|_| OnceLock::new()).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(key) = keys.get(i) else { break };
                let _ = slots[i].set(source.get(key, limit));
            });
        }
    });
    let filled = slots.into_iter().map(OnceLock::into_inner);
    filled.map(|r| r.expect("every key was taken")).collect()
}

/// A directory that holds a copy of a storage root, or a server-local
/// store.
pub struct LocalDir {
    root: PathBuf,
    name: String,
}

impl LocalDir {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let meta = fs::metadata(&root).map_err(|e| {
            ArchiveError::access(format!("cannot read source {}: {e}", root.display()))
        })?;
        if !meta.is_dir() {
            return Err(ArchiveError::access(format!(
                "source {} is not a directory",
                root.display()
            )));
        }
        fs::read_dir(&root).map_err(|e| {
            ArchiveError::access(format!("cannot list source {}: {e}", root.display()))
        })?;
        Ok(Self {
            name: root.display().to_string(),
            root,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path(&self, key: &str) -> Result<PathBuf> {
        check_key(key)?;
        Ok(self.root.join(key))
    }
}

/// A key is a relative path of plain components.
pub fn check_key(key: &str) -> Result<()> {
    let trimmed = key.trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == "..")
    {
        return Err(ArchiveError::malformed(format!(
            "storage key {key:?} is not a plain relative path"
        )));
    }
    Ok(())
}

impl Source for LocalDir {
    fn name(&self) -> &str {
        &self.name
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        // Prefixes in this format always end at a directory boundary.
        let dir = self.path(prefix)?;
        let mut out = Vec::new();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == IoKind::NotFound => return Ok(out),
            Err(e) => {
                return Err(ArchiveError::access(format!(
                    "cannot list {}: {e}",
                    dir.display()
                )))
            }
        };
        for entry in entries {
            let entry = entry
                .map_err(|e| ArchiveError::access(format!("cannot list {}: {e}", dir.display())))?;
            let file_type = entry
                .file_type()
                .map_err(|e| ArchiveError::access(e.to_string()))?;
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            if file_type.is_file() {
                out.push(format!("{}{name}", prefix_with_slash(prefix)));
            }
        }
        out.sort();
        Ok(out)
    }

    fn get(&self, key: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        let path = self.path(key)?;
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == IoKind::NotFound => return Ok(None),
            Err(e) if e.kind() == IoKind::PermissionDenied => {
                return Err(ArchiveError::access(format!(
                    "cannot read {}: {e}",
                    path.display()
                )))
            }
            Err(e) => {
                return Err(ArchiveError::access(format!(
                    "cannot read {}: {e}",
                    path.display()
                )))
            }
        };
        let len = file
            .metadata()
            .map_err(|e| ArchiveError::access(e.to_string()))?
            .len();
        if len > limit as u64 {
            return Err(ArchiveError::malformed(format!(
                "object {key} has {len} bytes, more than the limit of {limit}"
            )));
        }
        let mut buf = Vec::with_capacity(len as usize);
        file.take(limit as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|e| ArchiveError::access(format!("cannot read {}: {e}", path.display())))?;
        if buf.len() > limit {
            return Err(ArchiveError::malformed(format!(
                "object {key} grew beyond the limit of {limit}"
            )));
        }
        Ok(Some(buf))
    }
}

fn prefix_with_slash(prefix: &str) -> String {
    if prefix.ends_with('/') {
        prefix.to_string()
    } else {
        format!("{prefix}/")
    }
}
