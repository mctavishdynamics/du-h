//! What the mount needs of an open vault. The daemon answers with its keys,
//! its journal and its transfers; a test answers from memory.

use std::path::PathBuf;
use std::sync::Arc;

use drive_archive::{ArchiveError, Id};
use drive_client::Session;

pub type Result<T> = std::result::Result<T, ArchiveError>;

/// What an upload has to find at its place when it is published.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum On {
    /// Goes on top of the file with this name. When another device changed
    /// that one after this revision, both stay.
    Top { started: u64 },
    /// Makes a new file, or the next version of this file with this version.
    /// With anything else there, the transfer fails and publishes nothing.
    Exactly(Option<(Id, Id)>),
}

/// One file on its way into the vault. The same tag is the same request, and
/// asking for it again changes nothing.
#[derive(Clone, Debug)]
pub struct Upload {
    pub tag: String,
    pub source: PathBuf,
    /// The key of a source that is a sealed staging file.
    pub sealed: Option<[u8; 32]>,
    /// The length of the contents.
    pub size: u64,
    pub folder: Id,
    pub name: String,
    pub on: On,
}

/// How far a transfer is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Carried {
    Moving,
    /// It waits for the person, who reads why in the list of transfers.
    Waiting(String),
    Failed(String),
    Canceled,
    /// The vault has the version.
    Done(Id),
}

pub trait Vault: Send + Sync + 'static {
    /// The history that was verified last. It never waits for the network.
    fn session(&self) -> Result<Arc<Session>>;
    /// Runs a change on a new read of the history. Two never run at once.
    fn change(&self, f: &mut dyn FnMut(&mut Session) -> Result<()>) -> Result<()>;
    /// Whether the service answered the last time.
    fn online(&self) -> bool;
    /// The free and the whole space of the vault, as last heard.
    fn space(&self) -> Option<(u64, u64)>;
    /// The key that seals what this crate keeps on the disk.
    fn key(&self) -> Result<[u8; 32]>;

    fn upload(&self, u: &Upload) -> Result<()>;
    /// The state of the transfer with this tag, if there is one.
    fn carried(&self, tag: &str) -> Option<Carried>;
    /// Ends a transfer. It is an error when it may be published already.
    fn cancel(&self, tag: &str) -> Result<()>;
}
