//! What a vault remembers of the vault that it was imported from: which
//! version is which, and the times that the archive format has no field for.
//! It is an encrypted file in the system folder.

use std::collections::BTreeMap;

use drive_archive::{ArchiveError, Id};
use drive_client::view::commit_all;
use drive_client::{Result, Session};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::limit::{put_system_file, system_file};

/// The file in the system folder.
pub const IMPORTED_NAME: &str = "imported";
const FORMAT: &str = "drive-imported/1";

/// One imported version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// Its identifier in the new vault.
    pub id: String,
    /// The revision that committed it in the old vault, and when that was,
    /// in Unix seconds.
    pub revision: u64,
    pub at: u64,
}

/// The record of one import. Every key is an identifier of the old vault, in
/// hex as every identifier here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Imported {
    format: String,
    /// The old vault.
    pub vault: String,
    /// When the import began, in Unix seconds.
    pub began: u64,
    /// Its folders and files, with their identifiers in the new vault.
    pub nodes: BTreeMap<String, String>,
    pub versions: BTreeMap<String, Origin>,
}

impl Imported {
    pub fn new(vault: Id, began: u64) -> Self {
        Self {
            format: FORMAT.into(),
            vault: vault.hex(),
            began,
            nodes: BTreeMap::new(),
            versions: BTreeMap::new(),
        }
    }

    /// The record in the bytes of the file, or none when they are something
    /// else.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let r: Self = serde_json::from_slice(bytes).ok()?;
        (r.format == FORMAT).then_some(r)
    }

    /// Marks the imported ones in a list of the versions of a file, as the
    /// view `versions` answers it, with their times in the old vault.
    pub fn mark(&self, answer: &mut Value) {
        let by_new: BTreeMap<&str, &Origin> =
            self.versions.values().map(|o| (&o.id[..], o)).collect();
        for v in answer["versions"].as_array_mut().into_iter().flatten() {
            if let Some(o) = v["version"].as_str().and_then(|id| by_new.get(id)) {
                v["imported"] = json!({ "at": o.at, "revision": o.revision });
            }
        }
    }
}

/// The version that holds the record of this vault, if it has one.
pub fn record_id(s: &Session) -> Option<Id> {
    system_file(s, IMPORTED_NAME).map(|(_, v)| v.version_id)
}

/// Reads the record of this vault. It can be large: keep it by
/// [`record_id`].
pub fn read(s: &Session) -> Result<Option<Imported>> {
    match system_file(s, IMPORTED_NAME) {
        Some((_, v)) => Ok(Imported::parse(&s.read_version(v)?)),
        None => Ok(None),
    }
}

/// Makes `record` the record of the vault, unless another device changed the
/// one that it was made from.
pub fn write(s: &mut Session, record: &Imported, from: Option<Id>) -> Result<()> {
    let bytes = serde_json::to_vec(record).map_err(|e| ArchiveError::malformed(e.to_string()))?;
    let now = (s.clock)() as i64 * 1_000_000_000;
    let staged = s.stage_bytes(&bytes, now, IMPORTED_NAME)?;
    commit_all(s, std::slice::from_ref(&staged), |s| {
        if record_id(s) != from {
            return Err(ArchiveError::invalid(
                "another device imports into this vault; try again when it is done",
            ));
        }
        Ok(vec![put_system_file(s, IMPORTED_NAME, &staged)])
    })?;
    Ok(())
}

/// The records that an interface looked at last, so that a list of versions
/// asks the storage once.
#[derive(Default)]
pub struct Labels(Option<(Id, Option<Imported>)>);

impl Labels {
    /// Marks the imported versions in an answer. Without the storage the
    /// list stays as it is.
    pub fn mark(&mut self, s: &Session, answer: &mut Value) {
        let Some(id) = record_id(s) else { return };
        if self.0.as_ref().is_none_or(|(have, _)| *have != id) {
            match read(s) {
                Ok(r) => self.0 = Some((id, r)),
                Err(_) => return,
            }
        }
        if let Some((_, Some(r))) = &self.0 {
            r.mark(answer);
        }
    }
}
