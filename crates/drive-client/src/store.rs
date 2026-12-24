//! Where a client writes. A store never replaces an object: a repeat of the
//! same bytes succeeds and other bytes at an existing key are refused.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use drive_archive::archive::Archive;
use drive_archive::crypto::SigningKey;
use drive_archive::source::{check_key, Mark, Source};
use drive_archive::{layout, ArchiveError, Digest, Id};

use crate::epochs::GrantEnvelope;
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

    /// Reserves the revision that an owner device puts on `predecessor`
    /// instead of everything after it, up to the end `abandoned`.
    fn reserve_instead(
        &self,
        vault: Id,
        predecessor: (u64, Digest),
        abandoned: (u64, Digest),
    ) -> Result<Reservation> {
        let _ = abandoned;
        self.reserve(vault, predecessor.0, predecessor.1, &[])
    }

    /// Whether the last change of this store is accepted and not yet in the
    /// recovery storage.
    fn unsettled(&self) -> bool {
        false
    }

    /// Whether the last read of the history failed, while the store answered
    /// another request after `since`, in seconds.
    fn keeps_history_back(&self, since: u64) -> bool {
        let _ = since;
        false
    }

    /// Takes over records that a device kept, by key, in the order in which
    /// it got them. `archive` holds the same ones, and `head` is the last
    /// revision. The answer reads them, and what comes after them once
    /// [`Store::source`] asked for it. None from a store that reads
    /// everything anyway.
    fn resume(
        &self,
        records: Vec<(String, Arc<Vec<u8>>)>,
        archive: &Archive,
        head: (u64, Digest),
    ) -> Option<(Box<dyn Source>, Mark)> {
        let _ = (records, archive, head);
        None
    }

    /// Publishes a revision that was signed for `reservation`, and returns
    /// when the store holds it.
    fn publish(&self, vault: Id, reservation: &Reservation, revision: &[u8]) -> Result<()> {
        let _ = reservation;
        self.put(&layout::new_record_key(&vault), revision)
    }

    /// Stores the envelopes of devices, which are no part of the archive.
    /// They are there before a revision needs them.
    fn put_envelopes(&self, vault: Id, envelopes: &[GrantEnvelope]) -> Result<()>;

    /// The envelopes for the device that asks.
    fn envelopes(&self, vault: Id) -> Result<Vec<GrantEnvelope>>;

    /// Writes a signed record other than a revision or a manifest.
    fn publish_record(&self, vault: Id, record: &[u8]) -> Result<()> {
        self.put(&layout::new_record_key(&vault), record)
    }

    /// A reader of the same storage root that also shows the supplementary
    /// key envelopes, which a device has no use for. `fresh` reads them
    /// again instead of trusting what this store saw or wrote before.
    fn recovery_source(&self, fresh: bool) -> Result<Box<dyn Source>> {
        let _ = fresh;
        self.source()
    }

    /// A reader of the same storage root.
    fn source(&self) -> Result<Box<dyn Source>>;

    /// The signed history alone, from a service that refuses this device
    /// everything else because it was removed. None where a store has no
    /// such service.
    fn history(&self, vault: Id) -> Result<Option<Box<dyn Source>>> {
        let _ = vault;
        Ok(None)
    }
    /// The kind of the storage root, for the root hint of the first
    /// revision.
    fn kind(&self) -> &str;
    /// Where the storage root is, for the root hint and the kit.
    fn location(&self) -> String;
    /// The kind and the location hint of each storage root, for the first
    /// revision and the kit. A store behind a service asks it, because the
    /// kit is for the day when the service is gone.
    fn locations(&self) -> Result<Vec<(String, String)>> {
        Ok(vec![(self.kind().into(), self.location())])
    }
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
    objects: Arc<Mutex<Objects>>,
    envelopes: Arc<Mutex<Vec<GrantEnvelope>>>,
    location: String,
}

/// Objects by key, and their keys in the order in which they came.
struct Objects {
    of: Id,
    by_key: BTreeMap<String, Vec<u8>>,
    order: Vec<String>,
}

impl Default for Objects {
    fn default() -> Self {
        Self {
            of: Id::random(),
            by_key: BTreeMap::new(),
            order: Vec::new(),
        }
    }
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
        self.objects.lock().expect("store lock").by_key.clone()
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
        match objects.by_key.get(key) {
            Some(existing) if existing == bytes => Ok(()),
            Some(_) => Err(ArchiveError::invalid(format!(
                "object {key} exists with other bytes"
            ))),
            None => {
                objects.by_key.insert(key.to_string(), bytes.to_vec());
                objects.order.push(key.to_string());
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

    fn put_envelopes(&self, _vault: Id, envelopes: &[GrantEnvelope]) -> Result<()> {
        let mut all = self.envelopes.lock().expect("store lock");
        all.extend(envelopes.iter().cloned());
        Ok(())
    }

    fn envelopes(&self, _vault: Id) -> Result<Vec<GrantEnvelope>> {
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
            .by_key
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
        match objects.by_key.get(key) {
            None => Ok(None),
            Some(v) if v.len() > limit => Err(ArchiveError::malformed(format!(
                "object {key} is larger than {limit} bytes"
            ))),
            Some(v) => Ok(Some(v.clone())),
        }
    }

    fn added(&self, mark: Option<Mark>) -> Option<(Vec<String>, Mark)> {
        let objects = self.objects.lock().expect("store lock");
        since(objects.of, &objects.order, mark)
    }
}

/// The answer of [`Source::added`] from the keys in the order in which they
/// came. `of` names a list that only grows.
pub fn since(of: Id, order: &[String], mark: Option<Mark>) -> Option<(Vec<String>, Mark)> {
    let from = match mark {
        None => 0,
        Some(m) if m.of == of => m.count,
        Some(_) => return None,
    };
    let count = order.len();
    Some((order.get(from..)?.to_vec(), Mark { of, count }))
}

const PENDING: &str = "Saving recovery record: ";

/// The error of a change that was accepted and is not in the recovery
/// storage yet. It is neither lost nor saved, and nobody repeats it.
pub fn pending(operation: Id) -> ArchiveError {
    ArchiveError::access(format!(
        "{PENDING}the service has this change ({}) and stores it as soon as it can; until then nothing else can be changed",
        operation.hex()
    ))
}

/// The error of a change that was not made, because an earlier one is still
/// pending. It can be made once that one is saved.
pub fn behind_pending() -> ArchiveError {
    ArchiveError::access(format!(
        "{PENDING}the service still stores an earlier change, and this one was not made; try it again when that is saved"
    ))
}

pub fn is_pending(e: &ArchiveError) -> bool {
    e.message.contains(PENDING)
}
