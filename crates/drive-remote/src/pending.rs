//! The provisional previews of uploads, on the side of the clients.

use drive_archive::{ArchiveError, ErrorKind, Id};
use drive_client::Result;
use drive_protocol as wire;

use crate::{Failure, RemoteStore};

impl RemoteStore {
    pub fn pending_path(vault: Id) -> String {
        Self::path(&format!("/vaults/{vault}/pending-previews"))
    }

    /// The previews of all open uploads of a vault. An older service has
    /// none.
    pub fn pending_previews(&self, vault: Id) -> Result<Vec<Vec<u8>>> {
        let path = Self::pending_path(vault);
        match self.retrying(|| self.send::<wire::Sidecars>("GET", &path, &[])) {
            Ok(s) => Ok(s.sidecars.into_iter().map(|s| s.record).collect()),
            Err(e) => match e.into_error() {
                e if e.kind == ErrorKind::Missing => Ok(Vec::new()),
                e => Err(e),
            },
        }
    }

    pub fn put_pending(&self, session: Id, record: Vec<u8>) -> Result<()> {
        let body = serde_json::to_vec(&wire::SidecarBytes { record })
            .map_err(|e| ArchiveError::malformed(e.to_string()))?;
        let path = Self::path(&format!("/uploads/{session}/preview"));
        self.exchange("PUT", &path, &body, 1 << 16)
            .map(|_| ())
            .map_err(Failure::into_error)
    }

    pub fn discard_pending(&self, session: Id) -> Result<()> {
        let path = Self::path(&format!("/uploads/{session}/preview"));
        self.exchange("DELETE", &path, &[], 1 << 16)
            .map(|_| ())
            .map_err(Failure::into_error)
    }
}
