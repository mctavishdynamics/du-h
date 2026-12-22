//! The archive format of the drive: the one portable representation of a
//! vault in storage. The normative description is `docs/ARCHIVE-FORMAT.md`.
//!
//! This crate holds the encoding, the record kinds, the cryptographic
//! boundary, name rules, the recovery kit, history verification and catalog
//! replay. Writers and the Rust reader use it. The independent second reader
//! must never use it.

pub mod archive;
pub mod catalog;
pub mod crypto;
pub mod encoding;
pub mod error;
pub mod freshness;
pub mod history;
pub mod ids;
pub mod kit;
pub mod layout;
pub mod model;
pub mod names;
pub mod record;
pub mod recover;
pub mod snapshot;
pub mod source;

pub use error::{ArchiveError, ErrorKind};
pub use ids::{Digest, Id};

/// The archive format version that this crate writes.
pub const FORMAT_VERSION: u16 = 1;

/// The archive format versions that this crate reads.
pub const READABLE_FORMAT_VERSIONS: &[u16] = &[1];
