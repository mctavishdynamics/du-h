//! The preview of a file that is still being uploaded (format section 18.4).
//! It is a provisional sidecar of the recipe `upload-preview`, bound to the
//! upload and to nothing that is saved. It is no recipe of `RECIPES`: no
//! check of a derivative of a version lets one through, whoever signed it,
//! and what is here never opens a sidecar of a version.

use drive_archive::encoding::{decode, Encoder};
use drive_archive::model::{caps, Sidecar, SidecarContent, UPLOAD_PREVIEW as ROLE};
use drive_archive::{ArchiveError, Digest, Id};
use serde_json::{json, Value};

use crate::media::{Recipe, THUMBNAIL_PIXELS};
use crate::session::Session;
use crate::Result;

pub const UPLOAD_PREVIEW: Recipe = Recipe {
    id: ROLE,
    version: 1,
    shown_from: 1,
    roles: &[ROLE],
};

const CONTENT_TYPE: &str = "application/x-drive-upload-preview";
/// The largest picture. The service takes no larger record than
/// `drive_protocol::PENDING_BYTES`.
pub const PICTURE_BYTES: usize = 160 << 10;

/// A file that a device is uploading, as another device shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub operation: Id,
    /// The version that the upload makes when it succeeds.
    pub version: Id,
    pub folder: Id,
    pub name: String,
    pub size: u64,
    pub device: Id,
    pub width: u64,
    pub height: u64,
    pub jpeg: Vec<u8>,
}

impl Pending {
    /// For a client to show. `provisional` is always said.
    pub fn json(&self) -> Value {
        json!({
            "upload": self.operation.hex(),
            "folder": self.folder.hex(),
            "name": self.name,
            "size": self.size,
            "device": self.device.hex(),
            "width": self.width,
            "height": self.height,
            "provisional": true,
        })
    }
}

impl Session {
    /// Seals the preview of an upload of this device.
    pub fn seal_pending(&self, p: &Pending) -> Result<Vec<u8>> {
        if p.jpeg.len() > PICTURE_BYTES {
            return Err(ArchiveError::invalid("the preview is too large"));
        }
        let mut e = Encoder::new();
        e.bytes(1, &p.operation.0)
            .bytes(2, &p.folder.0)
            .text(3, &p.name)
            .u64(4, p.size)
            .bytes(5, &p.jpeg);
        let content = SidecarContent {
            content_type: CONTENT_TYPE.into(),
            width: p.width,
            height: p.height,
            payload: e.finish(),
        };
        Ok(Sidecar::create(
            self.state.vault(),
            p.version,
            Sidecar::pending_binding(p.operation),
            UPLOAD_PREVIEW.id,
            UPLOAD_PREVIEW.version,
            ROLE,
            true,
            self.state.device(),
            (self.clock)(),
            Digest::of(&p.operation.0),
            self.state.access_epoch,
            &self.keys.scope_access.recipient(),
            &content,
        )
        .seal(&self.keys.device))
    }

    /// Checks and opens the preview of an upload: a provisional sidecar from
    /// a device that may add files and derivatives and was never revoked, for
    /// a version that the vault does not have.
    pub fn open_pending(&self, record: &[u8]) -> Result<Pending> {
        let odd = |m: &str| ArchiveError::invalid(format!("the preview of an upload {m}"));
        let opened = Sidecar::open(record)?;
        let s = &opened.sidecar;
        if !s.provisional || s.recipe != UPLOAD_PREVIEW.id || s.role != ROLE {
            return Err(odd("is another derivative"));
        }
        if s.recipe_version != UPLOAD_PREVIEW.version {
            return Err(odd("has another version"));
        }
        self.check_signer(&opened, caps::READ | caps::DERIVE | caps::CONTRIBUTE)?;
        let saved = |id: Id| {
            let mut all = self.catalog.nodes.values().flat_map(|n| n.versions.iter());
            all.any(|v| v.version_id == id)
        };
        if saved(s.source_version) {
            return Err(odd("is for a version that is saved"));
        }
        let content = self.sidecar_content(s)?;
        if content.content_type != CONTENT_TYPE {
            return Err(odd("has another content"));
        }
        let f = decode(&content.payload, "preview of an upload")?;
        f.check_known(&[1, 2, 3, 4, 5])?;
        let p = Pending {
            operation: f.id(1)?,
            version: s.source_version,
            folder: f.id(2)?,
            name: f.text(3)?.to_string(),
            size: f.u64(4)?,
            device: s.signer_device,
            width: content.width,
            height: content.height,
            jpeg: f.bytes(5)?.to_vec(),
        };
        if Sidecar::pending_binding(p.operation) != s.source_manifest {
            return Err(odd("is bound to another upload"));
        }
        let most = u64::from(THUMBNAIL_PIXELS);
        if p.jpeg.len() > PICTURE_BYTES
            || !p.jpeg.starts_with(&[0xff, 0xd8])
            || !(1..=most).contains(&p.width)
            || !(1..=most).contains(&p.height)
            || p.name.is_empty()
        {
            return Err(odd("holds no small picture"));
        }
        Ok(p)
    }

    /// The uploads into a folder that these records show. What fails a check
    /// is left out.
    pub fn pending_in(&self, records: &[Vec<u8>], folder: Id) -> Vec<Pending> {
        let mut all: Vec<Pending> = records
            .iter()
            .filter_map(|r| self.open_pending(r).ok())
            .filter(|p| p.folder == folder)
            .collect();
        all.sort_by(|a, b| (&a.name, a.operation).cmp(&(&b.name, b.operation)));
        all.dedup_by_key(|p| p.operation);
        all
    }
}
