//! Where a client writes. A store never replaces an object: a repeat of the
//! same bytes succeeds and other bytes at an existing key are refused.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use drive_archive::source::{check_key, Source};
use drive_archive::ArchiveError;

use crate::Result;

/// A storage root that a client writes to and reads back.
pub trait Store {
    /// Writes an object at a new key, never over another object.
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()>;
    /// A reader of the same storage root.
    fn source(&self) -> Result<Box<dyn Source>>;
    /// The kind of the storage root, for the root hint of the first
    /// revision.
    fn kind(&self) -> &str;
    /// Where the storage root is, for the root hint and the kit.
    fn location(&self) -> String;
}

/// A store in memory. The browser build writes to it and hands the objects
/// to the page; tests use it as a storage root.
#[derive(Clone, Default)]
pub struct MemoryStore {
    objects: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    location: String,
}

impl MemoryStore {
    pub fn new(location: impl Into<String>) -> Self {
        Self {
            objects: Arc::default(),
            location: location.into(),
        }
    }

    /// Every object, by key in byte order.
    pub fn objects(&self) -> BTreeMap<String, Vec<u8>> {
        self.objects.lock().expect("store lock").clone()
    }

    /// Adds objects from another copy of the storage root.
    pub fn load(&self, objects: impl IntoIterator<Item = (String, Vec<u8>)>) -> Result<()> {
        for (k, v) in objects {
            self.put(&k, &v)?;
        }
        Ok(())
    }
}

impl Store for MemoryStore {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()> {
        check_key(key)?;
        let mut objects = self.objects.lock().expect("store lock");
        match objects.get(key) {
            Some(existing) if existing == bytes => Ok(()),
            Some(_) => Err(ArchiveError::invalid(format!(
                "object {key} exists with other bytes"
            ))),
            None => {
                objects.insert(key.to_string(), bytes.to_vec());
                Ok(())
            }
        }
    }

    fn source(&self) -> Result<Box<dyn Source>> {
        Ok(Box::new(self.clone()))
    }

    fn kind(&self) -> &str {
        "memory"
    }

    fn location(&self) -> String {
        self.location.clone()
    }
}

impl Source for MemoryStore {
    fn name(&self) -> &str {
        &self.location
    }

    /// The objects directly in the directory `prefix`, as a directory
    /// store lists them.
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        check_key(prefix)?;
        let dir = format!("{}/", prefix.trim_end_matches('/'));
        let objects = self.objects.lock().expect("store lock");
        Ok(objects
            .range(dir.clone()..)
            .take_while(|(k, _)| k.starts_with(&dir))
            .filter(|(k, _)| {
                let rest = &k[dir.len()..];
                !rest.contains('/') && !rest.starts_with('.')
            })
            .map(|(k, _)| k.clone())
            .collect())
    }

    fn get(&self, key: &str, limit: usize) -> Result<Option<Vec<u8>>> {
        check_key(key)?;
        let objects = self.objects.lock().expect("store lock");
        match objects.get(key) {
            None => Ok(None),
            Some(v) if v.len() > limit => Err(ArchiveError::malformed(format!(
                "object {key} is larger than {limit} bytes"
            ))),
            Some(v) => Ok(Some(v.clone())),
        }
    }
}
