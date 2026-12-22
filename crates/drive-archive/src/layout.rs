//! The layout of a storage root. These prefixes are part of the published
//! format and freeze with it.

use crate::Id;

/// The discovery prefix: one bootstrap object per vault.
pub const BOOTSTRAP_PREFIX: &str = "archive/bootstrap/";
/// The records area: manifests, revisions, envelopes, checkpoints and the
/// other signed records.
pub const RECORDS_PREFIX: &str = "archive/records/";
/// The objects area: data segments and sidecars.
pub const OBJECTS_PREFIX: &str = "archive/objects/";

pub fn bootstrap_key(vault: &Id) -> String {
    format!("{BOOTSTRAP_PREFIX}{}", vault.hex())
}

pub fn records_prefix(vault: &Id) -> String {
    format!("{RECORDS_PREFIX}{}/", vault.hex())
}

/// A fresh random key in the records area. Keys are unique per write
/// attempt and derive from nothing else.
pub fn new_record_key(vault: &Id) -> String {
    format!("{}{}", records_prefix(vault), Id::random().hex())
}

/// The derivative area of one source version.
pub const DERIVATIVES_PREFIX: &str = "archive/derivatives/";

pub fn derivatives_prefix(vault: &Id, version: &Id) -> String {
    format!("{DERIVATIVES_PREFIX}{}/{}/", vault.hex(), version.hex())
}

pub fn new_sidecar_key(vault: &Id, version: &Id) -> String {
    format!(
        "{}{}",
        derivatives_prefix(vault, version),
        Id::random().hex()
    )
}

pub fn object_key(vault: &Id, object: &Id) -> String {
    format!("{OBJECTS_PREFIX}{}/{}", vault.hex(), object.hex())
}
