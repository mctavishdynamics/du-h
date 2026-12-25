//! The local side of a synchronization. What it needs of the system is in
//! [`Root`], which each system has in a form of its own.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

#[cfg(all(target_os = "linux", not(drive_sync_walk)))]
mod linux;
#[cfg(all(target_os = "linux", not(drive_sync_walk)))]
pub use linux::Root;
#[cfg(any(target_os = "macos", drive_sync_walk))]
mod macos;
#[cfg(any(target_os = "macos", drive_sync_walk))]
pub use macos::Root;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Root;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod none;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub use none::Root;

/// The marker in the folder, which says which synchronization it belongs to.
pub const MARKER: &str = ".drive-sync";
/// Where downloads are written until they are whole.
pub const BESIDE: &str = ".drive-sync-tmp";
/// Where deleted files go when the trash is on another file system.
pub const REMOVED: &str = ".drive-removed";

/// What the file system says of one entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stat {
    pub ino: u64,
    /// When the inode was made, or 0 where the file system does not say.
    pub born_ns: i64,
    pub size: u64,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
}

impl Stat {
    /// What stays the same when the entry gets another name. The number alone
    /// is not enough: a file system gives it to a new file once it is free.
    pub fn identity(&self) -> (u64, i64) {
        (self.ino, self.born_ns)
    }

    /// The same contents as far as a rename leaves them alone.
    pub fn same_contents(&self, o: &Self) -> bool {
        (self.ino, self.size, self.mtime_ns) == (o.ino, o.size, o.mtime_ns)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub dir: bool,
    pub stat: Stat,
}

#[derive(Default)]
pub struct Scan {
    pub items: BTreeMap<String, Local>,
    /// Places where something is that this program does not look into, with
    /// everything below them.
    pub covered: BTreeSet<String>,
    /// Something could not be read, so nothing counts as missing.
    pub blind: bool,
    /// The identities of ignored entries.
    pub ignored: HashSet<(u64, i64)>,
    pub notes: Vec<(String, String)>,
}

/// The folder above, "" for the root, and the name.
pub fn split(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.into()
    } else {
        format!("{dir}/{name}")
    }
}
