//! Writing to a local store: a server-local directory or a directory that
//! a test uses as a storage root. Writes are atomic and never replace an
//! existing object.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use drive_archive::source::{check_key, LocalDir, Source};
use drive_archive::{ArchiveError, Id};
use drive_client::{DirectUpload, Store, VersionUpload};

pub struct LocalStore {
    root: PathBuf,
}

impl LocalStore {
    pub fn open(root: &Path) -> Result<Self, ArchiveError> {
        fs::create_dir_all(root).map_err(|e| {
            ArchiveError::access(format!("cannot create store {}: {e}", root.display()))
        })?;
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Writes an object at a new key. An identical object at the key is a
    /// repeat of the same attempt and succeeds; other bytes are refused.
    fn write(&self, key: &str, bytes: &[u8]) -> Result<(), ArchiveError> {
        check_key(key)?;
        let path = self.root.join(key);
        let dir = path.parent().expect("keys have a directory");
        fs::create_dir_all(dir)
            .map_err(|e| ArchiveError::access(format!("cannot create {}: {e}", dir.display())))?;
        if let Ok(existing) = fs::read(&path) {
            if existing == bytes {
                return Ok(());
            }
            return Err(ArchiveError::invalid(format!(
                "object {key} exists with other bytes"
            )));
        }
        let tmp = dir.join(format!(".tmp-{}", Id::random().hex()));
        let result = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            // A hard link fails when the name exists, so nothing is replaced.
            fs::hard_link(&tmp, &path)?;
            fs::remove_file(&tmp)?;
            if let Ok(d) = fs::File::open(dir) {
                let _ = d.sync_all();
            }
            Ok::<_, std::io::Error>(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result.map_err(|e| ArchiveError::access(format!("cannot write {key}: {e}")))
    }
}

impl Store for LocalStore {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<(), ArchiveError> {
        self.write(key, bytes)
    }

    fn begin_version<'a>(
        &'a self,
        vault: Id,
        _bounds: &[u64],
    ) -> Result<Box<dyn VersionUpload + 'a>, ArchiveError> {
        Ok(Box::new(DirectUpload::new(self, vault)))
    }

    fn source(&self) -> Result<Box<dyn Source>, ArchiveError> {
        Ok(Box::new(LocalDir::open(&self.root)?))
    }

    fn kind(&self) -> &str {
        "local"
    }

    fn location(&self) -> String {
        self.root.display().to_string()
    }
}
