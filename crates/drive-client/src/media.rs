//! Media derivatives in the client core: the fixed set of recipes, the
//! sidecars that a device makes, and the check that every client runs
//! before it shows a derivative. A derivative from a device that was ever
//! revoked is never shown, whenever it was made.

use drive_archive::catalog::{KeyRing, VersionEntry};
use drive_archive::model::{caps, OpenedSidecar, Sidecar, SidecarContent};
use drive_archive::{ArchiveError, Digest, Id};

use crate::session::Session;
use crate::Result;

/// The sizes of MediaDefaults, in pixels of the longer edge.
pub const PLACEHOLDER_PIXELS: u32 = 32;
pub const THUMBNAIL_PIXELS: u32 = 320;
pub const PREVIEW_PIXELS: u32 = 1600;

/// A recipe: a fixed transformation that a client builds every decoder
/// invocation for itself. Jobs name recipes; they never carry commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recipe {
    pub id: &'static str,
    pub version: u64,
    pub roles: &'static [&'static str],
}

pub const IMAGE_PREVIEWS: Recipe = Recipe {
    id: "image-previews",
    version: 1,
    roles: &["placeholder", "thumbnail", "preview"],
};

pub const VIDEO_POSTER: Recipe = Recipe {
    id: "video-poster",
    version: 1,
    roles: &["placeholder", "thumbnail", "poster"],
};

pub const RECIPES: &[Recipe] = &[IMAGE_PREVIEWS, VIDEO_POSTER];

pub fn recipe(id: &str) -> Option<Recipe> {
    RECIPES.iter().copied().find(|r| r.id == id)
}

/// The longer edge of a role, in pixels.
pub fn role_pixels(role: &str) -> u32 {
    match role {
        "placeholder" => PLACEHOLDER_PIXELS,
        "thumbnail" => THUMBNAIL_PIXELS,
        _ => PREVIEW_PIXELS,
    }
}

/// The recipe for a file, from its name and content type hint. Unknown
/// media gets none: the original stays downloadable.
pub fn recipe_for(name: &[u8], content_type: &str) -> Option<Recipe> {
    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    let image = matches!(
        ext,
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "tif" | "tiff"
    ) || content_type.starts_with("image/");
    let video = matches!(ext, "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi")
        || content_type.starts_with("video/");
    if image {
        Some(IMAGE_PREVIEWS)
    } else if video {
        Some(VIDEO_POSTER)
    } else {
        None
    }
}

impl Session {
    /// The key ring of this device: its scope access key.
    pub fn device_keyring(&self) -> KeyRing {
        KeyRing {
            recovery: Vec::new(),
            scope_access: vec![(
                self.state.scope(),
                self.state.access_epoch,
                self.keys.scope_access.clone_identity(),
            )],
        }
    }

    /// Reads every byte of a version, checking every segment and the
    /// whole-file digest.
    pub fn read_version(&self, version: &VersionEntry) -> Result<Vec<u8>> {
        let m = self
            .archive
            .manifest(&version.manifest_digest, &self.history, version.revision)?;
        let keyring = self.device_keyring();
        let key = self.archive.version_key(m, &keyring)?;
        let secret = m.manifest.open_secret(&key)?;
        let mut out = Vec::with_capacity(secret.size as usize);
        for (segment, segment_secret) in m.manifest.segments.iter().zip(&secret.segments) {
            let fetched = self.archive.fetch_segment(segment);
            let bytes = fetched.bytes.ok_or_else(|| {
                ArchiveError::missing(format!("segment {} is not readable", segment.object_id))
            })?;
            let plain = drive_archive::archive::Archive::open_segment(
                &bytes,
                segment,
                segment_secret,
                &key,
            )?;
            out.extend_from_slice(&plain);
        }
        if out.len() as u64 != secret.size || Digest::of(&out) != secret.file_digest {
            return Err(ArchiveError::auth(
                "the version does not match its whole-file digest",
            ));
        }
        Ok(out)
    }

    /// The whole-file digest and content type hint of a version.
    pub fn version_facts(&self, version: &VersionEntry) -> Result<(Digest, String, u64)> {
        let m = self
            .archive
            .manifest(&version.manifest_digest, &self.history, version.revision)?;
        let key = self.archive.version_key(m, &self.device_keyring())?;
        let secret = m.manifest.open_secret(&key)?;
        Ok((secret.file_digest, secret.content_type, secret.size))
    }

    /// Seals one derivative of a version as a sidecar of this device.
    pub fn seal_sidecar(
        &self,
        version: &VersionEntry,
        recipe: Recipe,
        role: &str,
        job_key: Digest,
        content: &SidecarContent,
    ) -> Vec<u8> {
        Sidecar::create(
            self.state.vault(),
            version.version_id,
            version.manifest_digest,
            recipe.id,
            recipe.version,
            role,
            false,
            self.state.device(),
            (self.clock)(),
            job_key,
            self.state.access_epoch,
            &self.keys.scope_access.recipient(),
            content,
        )
        .seal(&self.keys.device)
    }

    /// The check before a derivative is shown: its signature, a signer that
    /// holds read and derive at the verified head and was never revoked, a
    /// binding to this version and its manifest, and a current recipe.
    pub fn check_sidecar(&self, bytes: &[u8], version: &VersionEntry) -> Result<OpenedSidecar> {
        let opened = Sidecar::open(bytes)?;
        let s = &opened.sidecar;
        if s.vault_id != self.state.vault() {
            return Err(ArchiveError::invalid("the derivative names another vault"));
        }
        if s.source_version != version.version_id || s.source_manifest != version.manifest_digest {
            return Err(ArchiveError::invalid(
                "the derivative is bound to another version",
            ));
        }
        let Some(head) = self.history.head() else {
            return Err(ArchiveError::invalid("no verified head"));
        };
        let state = &head.state;
        if state
            .grants
            .values()
            .any(|g| g.grant.device_id == s.signer_device && g.revoked_at.is_some())
        {
            return Err(ArchiveError::auth(
                "the derivative is from a revoked device and is never shown",
            ));
        }
        let bits = state.capabilities(
            s.signer_device,
            &opened.signer_key,
            head.number,
            s.created_at,
        );
        if bits & (caps::READ | caps::DERIVE) != caps::READ | caps::DERIVE {
            return Err(ArchiveError::auth(
                "the signer of the derivative holds no derive grant",
            ));
        }
        match recipe(&s.recipe) {
            Some(r) if s.recipe_version >= r.version => {}
            Some(_) => return Err(ArchiveError::invalid("the derivative's recipe is outdated")),
            None => return Err(ArchiveError::invalid("the derivative's recipe is unknown")),
        }
        Ok(opened)
    }

    /// The newest shown derivative of a role among `records`.
    pub fn best_sidecar(
        &self,
        records: &[Vec<u8>],
        version: &VersionEntry,
        role: &str,
    ) -> Option<(OpenedSidecar, SidecarContent)> {
        records
            .iter()
            .filter_map(|b| self.check_sidecar(b, version).ok())
            .filter(|o| o.sidecar.role == role && !o.sidecar.provisional)
            .max_by_key(|o| (o.sidecar.recipe_version, o.sidecar.created_at))
            .and_then(|o| {
                let c = o.sidecar.content(&self.keys.scope_access).ok()?;
                Some((o, c))
            })
    }

    /// The version that a job names, when it is still in the catalog.
    pub fn find_version(&self, version: Id, manifest: Digest) -> Option<(Vec<u8>, VersionEntry)> {
        self.catalog.nodes.values().find_map(|n| {
            n.versions
                .iter()
                .find(|v| v.version_id == version && v.manifest_digest == manifest && !v.purged)
                .map(|v| (n.name.clone(), v.clone()))
        })
    }
}
