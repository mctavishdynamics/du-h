//! The vault as local files. A mount shows it as a folder of the computer,
//! and a synchronization keeps a folder the same as one of the vault; see
//! `VaultMount` and `FolderSync` in the specification. This crate knows no daemon: it asks a
//! [`Vault`] for the verified session, for changes and for transfers, so that
//! a process can serve any number of vaults.

pub mod flight;
#[cfg(target_os = "linux")]
pub mod helper;
#[cfg(target_os = "linux")]
pub mod mount;
#[cfg(not(target_os = "linux"))]
#[path = "no_mount.rs"]
pub mod mount;
pub mod reader;
pub mod seal;
pub mod sealed;
#[cfg(target_os = "linux")]
pub mod staging;
pub mod sync;
pub mod vault;

#[cfg(not(target_os = "linux"))]
pub use mount::helper;
pub use vault::{Carried, On, Upload, Vault};

/// Milliseconds of a test switch, and nothing in a release.
pub(crate) fn test_ms(name: &str, usual: u64) -> std::time::Duration {
    #[cfg(debug_assertions)]
    let given = std::env::var(name).ok().and_then(|v| v.parse().ok());
    #[cfg(not(debug_assertions))]
    let given: Option<u64> = {
        let _ = name;
        None
    };
    std::time::Duration::from_millis(given.unwrap_or(usual))
}
