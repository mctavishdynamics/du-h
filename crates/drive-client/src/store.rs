//! Where a client writes. A store never replaces an object: a repeat of the
//! same bytes succeeds and other bytes at an existing key are refused.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use drive_archive::crypto::SigningKey;
use drive_archive::source::{check_key, Source};
use drive_archive::{layout, ArchiveError, Digest, Id};

use crate::Result;

/// The writing of the objects of one version: its segments in any order,
/// then its manifest.
pub trait VersionUpload {
    /// Writes one sealed segment object. A repeat with the same bytes
    /// succeeds.
    fn put_segment(&mut self, index: u64, object_id: Id, object: &[u8]) -> Result<()>;
    /// Writes the signed manifest after every segment has a receipt.
    fn put_manifest(&mut self, manifest: &[u8]) -> Result<()>;
}

/// The permission to sign the next revision. A store without a service
/// gives the zero reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reservation {
    pub reservation_id: Id,
    /// The operation identifier of the change, made once before the first
    /// attempt.
    pub operation_id: Id,
}

impl Reservation {
    /// The reservation of a store without a service.
    pub fn local() -> Self {
        Self {
            reservation_id: Id::ZERO,
            operation_id: Id::random(),
        }
    }
}

/// The vault keys sealed for the device of one grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceEnvelope {
    pub grant_id: Id,
    /// The access epoch of the newest key in the envelope.
    pub access_epoch: u64,
    pub envelope: Vec<u8>,
}

/// A storage root that a client writes to and reads back. The default
/// methods write directly into the storage root; a store behind the
/// service replaces them with the protocol operations.
pub trait Store: Send + Sync {
    /// Writes an object at a new key, never over another object.
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()>;

    /// Writes the bootstrap and the first revision of a new vault.
    /// `operation_id` is the operation identifier of the first revision;
    /// `device` is the first device, which signs requests to a service.
    fn create_vault(
        &self,
        vault: Id,
        bootstrap: &[u8],
        first_revision: &[u8],
        operation_id: Id,
        device: (Id, &SigningKey),
    ) -> Result<()> {
        let _ = (operation_id, device);
        self.put(&layout::bootstrap_key(&vault), bootstrap)?;
        self.put(&layout::new_record_key(&vault), first_revision)
    }

    /// Starts the upload of one version. `bounds` holds the largest object
    /// length of each segment.
    fn begin_version<'a>(
        &'a self,
        vault: Id,
        bounds: &[u64],
    ) -> Result<Box<dyn VersionUpload + 'a>>;

    /// Reserves the next revision on `predecessor` for a change that
    /// references `versions`.
    fn reserve(
        &self,
        vault: Id,
        predecessor_number: u64,
        predecessor: Digest,
        versions: &[Id],
    ) -> Result<Reservation> {
        let _ = (vault, predecessor_number, predecessor, versions);
        Ok(Reservation::local())
    }

    /// Publishes a revision that was signed for `reservation`, and returns
    /// when the store holds it.
    fn publish(&self, vault: Id, reservation: &Reservation, revision: &[u8]) -> Result<()> {
        let _ = reservation;
        self.put(&layout::new_record_key(&vault), revision)
    }

    /// The signed history alone, from a service that refuses this device
    /// everything else because it was removed. None where a store has no
    /// such service.
    fn history(&self, vault: Id) -> Result<Option<Box<dyn Source>>> {
        let _ = vault;
        Ok(None)
    }

    /// Hands sealed key envelopes to the devices of current grants. The
    /// store keeps every envelope that it was given; none replaces another.
    fn put_envelopes(&self, vault: Id, envelopes: &[DeviceEnvelope]) -> Result<()> {
        let _ = (vault, envelopes);
        Err(ArchiveError::invalid(
            "this store has no service that could hand a new vault key to the other devices",
        ))
    }

    /// The key envelopes for the current grants of this device.
    fn envelopes(&self, vault: Id) -> Result<Vec<DeviceEnvelope>> {
        let _ = vault;
        Ok(Vec::new())
    }

    /// A reader of the same storage root.
    fn source(&self) -> Result<Box<dyn Source>>;
    /// The kind of the storage root, for the root hint of the first
    /// revision.
    fn kind(&self) -> &str;
    /// Where the storage root is, for the root hint and the kit.
    fn location(&self) -> String;
}

/// The upload of a version straight into a storage root.
pub struct DirectUpload<'a> {
    store: &'a dyn Store,
    vault: Id,
}

impl<'a> DirectUpload<'a> {
    pub fn new(store: &'a dyn Store, vault: Id) -> Self {
        Self { store, vault }
    }
}

impl VersionUpload for DirectUpload<'_> {
    fn put_segment(&mut self, _index: u64, object_id: Id, object: &[u8]) -> Result<()> {
        self.store
            .put(&layout::object_key(&self.vault, &object_id), object)
    }

    fn put_manifest(&mut self, manifest: &[u8]) -> Result<()> {
        self.store
            .put(&layout::new_record_key(&self.vault), manifest)
    }
}

/// A store in memory. The browser build writes to it and hands the objects
/// to the page; tests use it as a storage root.
#[derive(Clone, Default)]
pub struct MemoryStore {
    objects: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    envelopes: Arc<Mutex<Vec<DeviceEnvelope>>>,
    location: String,
}

impl MemoryStore {
    pub fn new(location: impl Into<String>) -> Self {
        Self {
            objects: Arc::default(),
            envelopes: Arc::default(),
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

    fn begin_version<'a>(
        &'a self,
        vault: Id,
        _bounds: &[u64],
    ) -> Result<Box<dyn VersionUpload + 'a>> {
        Ok(Box::new(DirectUpload::new(self, vault)))
    }

    fn put_envelopes(&self, _vault: Id, envelopes: &[DeviceEnvelope]) -> Result<()> {
        let mut held = self.envelopes.lock().expect("store lock");
        held.extend_from_slice(envelopes);
        Ok(())
    }

    fn envelopes(&self, _vault: Id) -> Result<Vec<DeviceEnvelope>> {
        Ok(self.envelopes.lock().expect("store lock").clone())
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
