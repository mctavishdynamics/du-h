//! The client core of ClientCore: the rules that every client implements
//! once, built natively and to WebAssembly. Platform input and output stay
//! outside: the caller supplies the store and the clock.
//!
//! The writer authenticates the head that it sees before each change and
//! refuses a head that does not extend the head that it verified last.

pub mod access;
pub mod between;
pub mod cache;
pub mod conflict;
pub mod content;
pub mod epochs;
pub mod media;
pub mod pairing;
pub mod pending;
pub mod placement;
pub mod recovery;
pub mod resolve;
pub mod rotation;
pub mod search;
pub mod session;
pub mod sharing;
pub mod stage;
pub mod state;
pub mod store;
pub mod view;

pub use epochs::GrantEnvelope;
pub use session::{create_vault, split_path, Created, Session, StagedVersion};
pub use stage::{
    content_type, plan_listing, seal_segment, seal_segment_for, ListedEntry, PlanEntry,
    SealedSegment, SourceHasher, SourceHashes, UploadReport,
};
pub use store::{DirectUpload, MemoryStore, Reservation, Store, VersionUpload};

pub type Result<T> = std::result::Result<T, drive_archive::ArchiveError>;

/// The clock of the platform, in seconds since the Unix epoch.
pub type Clock = fn() -> u64;

/// The system clock of a native platform.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub fn system_clock() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The name of the reserved system area at the root.
pub const SYSTEM_FOLDER_NAME: &str = ".drive-system";
/// The name of the probe version in the system area.
pub const PROBE_NAME: &str = "recovery-probe";
