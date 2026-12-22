//! The native client-only writer of milestone 1: the client core with a
//! local store, the system clock, files on disk and the device state in an
//! encrypted file.

pub mod state;
pub mod store;
pub mod upload;

use std::path::Path;
use std::sync::Arc;

pub use drive_client::{
    split_path, Created, Session, StagedVersion, PROBE_NAME, SYSTEM_FOLDER_NAME,
};
use drive_client::{system_clock, Store};
use state::DeviceState;
use store::LocalStore;

pub type Result<T> = drive_client::Result<T>;

pub fn now() -> u64 {
    system_clock()
}

/// Creates a vault in a local store.
pub fn create_vault(store_root: &Path, device_label: &str) -> Result<Created> {
    let store = LocalStore::open(store_root)?;
    drive_client::create_vault(&store, device_label, system_clock)
}

/// Opens the vault in a local store and verifies every revision from the
/// last verified head to the head in the store.
pub fn open(store_root: &Path, state: DeviceState) -> Result<Session> {
    let store: Arc<dyn Store> = Arc::new(LocalStore::open(store_root)?);
    Session::open(store, state, system_clock)
}
