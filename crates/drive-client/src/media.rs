//! Media derivatives in the client core: the fixed set of recipes, the
//! sidecars that a device makes, and the check that every client runs
//! before it shows a derivative. A derivative from a device that was ever
//! revoked is never shown, whenever it was made.

use drive_archive::catalog::{KeyRing, VersionEntry};
use drive_archive::encoding::{decode, Encoder};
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
    /// The oldest version whose results still show until newer ones exist.
    pub shown_from: u64,
    pub roles: &'static [&'static str],
}

pub const IMAGE_PREVIEWS: Recipe = Recipe {
    id: "image-previews",
    // 2: transparent parts are white. Version 1 made them black.
    version: 2,
    shown_from: 1,
    roles: &["placeholder", "thumbnail", "preview"],
};

pub const VIDEO_POSTER: Recipe = Recipe {
    id: "video-poster",
    version: 1,
    shown_from: 1,
    roles: &["placeholder", "thumbnail", "poster"],
};

/// The first page of a PDF. A recipe of its own, so that a client that cannot
/// draw one leaves the job to another.
pub const PDF_PREVIEWS: Recipe = Recipe {
    id: "pdf-previews",
    version: 1,
    shown_from: 1,
    roles: IMAGE_PREVIEWS.roles,
};

/// A smaller streaming copy of a video. Its one result is the index; the
/// pieces are published before it (format section 18.1).
pub const VIDEO_PROXY: Recipe = Recipe {
    id: "video-proxy",
    version: 1,
    shown_from: 1,
    roles: &[PROXY],
};

/// The role of the index of a proxy, and of each of its pieces.
pub const PROXY: &str = "proxy";
pub const PROXY_PIECE: &str = "proxy-piece";

/// A copy for a slow connection, in the same form. It is a recipe and has
/// roles of its own, so that a client that knows only the other copy never
/// takes one for the other.
pub const VIDEO_PROXY_LOW: Recipe = Recipe {
    id: "video-proxy-low",
    version: 1,
    shown_from: 1,
    roles: &[PROXY_LOW],
};

pub const PROXY_LOW: &str = "proxy-low";
pub const PROXY_LOW_PIECE: &str = "proxy-low-piece";

/// Small pictures of a video at even steps, in one sheet: what a person sees
/// when they look for a place in it. A client that knows nothing of it, and
/// every reader, leaves it alone.
pub const VIDEO_SCRUB: Recipe = Recipe {
    id: "video-scrub",
    version: 1,
    shown_from: 1,
    roles: &[SCRUB],
};

pub const SCRUB: &str = "scrub";
/// The longer edge of one picture of a sheet, and how many it holds.
pub const SCRUB_PIXELS: u32 = 160;
pub const SCRUB_COLUMNS: u64 = 10;
pub const SCRUB_PICTURES: u64 = 100;

/// The plaintext of one piece: at the proxy bitrate about eight seconds,
/// so a seek fetches little.
pub const PIECE_BYTES: usize = 2 << 20;
/// More than a day of video.
const MAX_PIECES: usize = 100_000;

pub const RECIPES: &[Recipe] = &[
    IMAGE_PREVIEWS,
    VIDEO_POSTER,
    PDF_PREVIEWS,
    VIDEO_PROXY,
    VIDEO_SCRUB,
    VIDEO_PROXY_LOW,
    crate::content::CONTENT_INDEX,
];

/// The payload of a `proxy` sidecar: the pieces of the stream in order. No
/// pieces means that the original plays well as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxyIndex {
    pub duration_ms: u64,
    /// The digest of each piece's sidecar record, and its plaintext length.
    pub pieces: Vec<(Digest, u64)>,
}

impl ProxyIndex {
    pub fn size(&self) -> u64 {
        self.pieces.iter().map(|p| p.1).sum()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u64(1, self.duration_ms).list(
            2,
            self.pieces.iter().map(|(digest, length)| {
                let mut p = Encoder::new();
                p.bytes(1, &digest.0).u64(2, *length);
                p.finish()
            }),
        );
        e.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let f = decode(bytes, "proxy index")?;
        f.check_known(&[1, 2])?;
        let list = f.list(2)?;
        if list.len() > MAX_PIECES {
            return Err(ArchiveError::malformed("a proxy has too many pieces"));
        }
        let mut pieces = Vec::with_capacity(list.len());
        for item in &list {
            let p = f.nested(item, "proxy piece")?;
            p.check_known(&[1, 2])?;
            let length = p.u64(2)?;
            if length == 0 || length > PIECE_BYTES as u64 {
                return Err(ArchiveError::malformed("the length of a proxy piece"));
            }
            pieces.push((p.digest(1)?, length));
        }
        Ok(Self {
            duration_ms: f.u64(1)?,
            pieces,
        })
    }
}

/// The payload of a `scrub` sidecar (format section 18.2). The width and the
/// height of the sidecar are those of one picture. No pictures means that the
/// video does not tell its length.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScrubSheet {
    pub duration_ms: u64,
    /// The time from one picture to the next.
    pub step_ms: u64,
    pub columns: u64,
    pub pictures: u64,
    /// The sheet: the pictures from left to right, row by row.
    pub image: Vec<u8>,
}

impl ScrubSheet {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u64(1, self.duration_ms)
            .u64(2, self.step_ms)
            .u64(3, self.columns)
            .u64(4, self.pictures)
            .bytes(5, &self.image);
        e.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let f = decode(bytes, "scrub sheet")?;
        f.check_known(&[1, 2, 3, 4, 5])?;
        let s = Self {
            duration_ms: f.u64(1)?,
            step_ms: f.u64(2)?,
            columns: f.u64(3)?,
            pictures: f.u64(4)?,
            image: f.bytes(5)?.to_vec(),
        };
        let empty = s.pictures == 0 && s.image.is_empty();
        let whole = (1..=SCRUB_PICTURES).contains(&s.pictures)
            && (1..=SCRUB_COLUMNS).contains(&s.columns)
            && s.step_ms > 0
            && !s.image.is_empty();
        if !empty && !whole {
            return Err(ArchiveError::malformed("the measures of a scrub sheet"));
        }
        Ok(s)
    }
}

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

/// The RAW files of cameras. Their previews come from the picture that the
/// camera put inside, never from the data of the sensor.
pub const RAW: &[&str] = &["cr2", "cr3", "nef", "arw", "dng", "raf", "orf", "rw2"];

/// The recipe for a file, from its name and content type hint. Unknown
/// media gets none: the original stays downloadable.
pub fn recipe_for(name: &[u8], content_type: &str) -> Option<Recipe> {
    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    let image = matches!(
        ext,
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "heic" | "heif" | "avif"
    ) || RAW.contains(&ext)
        || content_type.starts_with("image/");
    let video = matches!(
        ext,
        "mp4"
            | "m4v"
            | "mov"
            | "mkv"
            | "webm"
            | "avi"
            | "mts"
            | "m2ts"
            | "3gp"
            | "wmv"
            | "flv"
            | "mpg"
            | "mpeg"
            | "vob"
    ) || content_type.starts_with("video/");
    if image {
        Some(IMAGE_PREVIEWS)
    } else if video {
        Some(VIDEO_POSTER)
    } else if ext == "pdf" || content_type == "application/pdf" {
        Some(PDF_PREVIEWS)
    } else {
        None
    }
}

/// Whether a shown derivative of a file should be made again: an older
/// recipe made it, and got files of this kind wrong.
pub fn outdated(name: &[u8], made: &Sidecar) -> bool {
    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    made.recipe == IMAGE_PREVIEWS.id
        && made.recipe_version < 2
        && matches!(ext, "png" | "webp" | "gif" | "tif" | "tiff")
}

/// What a file gets beside its previews. Each is a job, since it can take
/// long.
pub fn beside_previews(name: &[u8], content_type: &str) -> &'static [Recipe] {
    if recipe_for(name, content_type) == Some(VIDEO_POSTER) {
        VIDEO_WORK
    } else {
        &[]
    }
}

const VIDEO_WORK: &[Recipe] = &[VIDEO_SCRUB, VIDEO_PROXY, VIDEO_PROXY_LOW];

impl Session {
    /// The key ring of this device: its scope access keys.
    pub fn device_keyring(&self) -> KeyRing {
        crate::session::keyring(&self.state, &self.keys)
    }

    /// Opens a sidecar, which can be from an earlier access epoch.
    pub(crate) fn sidecar_content(&self, sidecar: &Sidecar) -> Result<SidecarContent> {
        let mut last = Err(ArchiveError::wrong_key("no key opens the derivative"));
        for key in self.scope_identities() {
            last = sidecar.content(key);
            if last.is_ok() {
                break;
            }
        }
        last
    }

    /// Reads every byte of a version, checking every segment and the
    /// whole-file digest.
    pub fn read_version(&self, version: &VersionEntry) -> Result<Vec<u8>> {
        let m = self.archive.version_manifest(version, &self.history)?;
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
        let m = self.archive.version_manifest(version, &self.history)?;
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
        self.check_opened(&opened, version)?;
        Ok(opened)
    }

    /// The same check for a derivative whose signature was verified before:
    /// its signer may have lost its rights since.
    pub fn check_opened(&self, opened: &OpenedSidecar, version: &VersionEntry) -> Result<()> {
        let s = &opened.sidecar;
        if s.provisional {
            return Err(ArchiveError::invalid(
                "the derivative is bound to an upload that was not finished",
            ));
        }
        if s.source_version != version.version_id || s.source_manifest != version.manifest_digest {
            return Err(ArchiveError::invalid(
                "the derivative is bound to another version",
            ));
        }
        self.check_signer(opened, caps::READ | caps::DERIVE)?;
        match recipe(&s.recipe) {
            Some(r) if s.recipe_version >= r.shown_from => {}
            Some(_) => return Err(ArchiveError::invalid("the derivative's recipe is outdated")),
            None => return Err(ArchiveError::invalid("the derivative's recipe is unknown")),
        }
        Ok(())
    }

    /// The signer of a derivative of this vault holds `need` at the verified
    /// head and was never revoked.
    pub(crate) fn check_signer(&self, opened: &OpenedSidecar, need: u64) -> Result<()> {
        let s = &opened.sidecar;
        if s.vault_id != self.state.vault() {
            return Err(ArchiveError::invalid("the derivative names another vault"));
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
        if bits & need != need {
            return Err(ArchiveError::auth(
                "the signer of the derivative holds no derive grant",
            ));
        }
        Ok(())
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
            .filter(|o| o.sidecar.role == role)
            .max_by_key(|o| (o.sidecar.recipe_version, o.sidecar.created_at))
            .and_then(|o| {
                let c = self.sidecar_content(&o.sidecar).ok()?;
                Some((o, c))
            })
    }

    /// The checked index of the proxy of a version, or of its low one, with
    /// its content type, width and height.
    pub fn proxy(
        &self,
        records: &[Vec<u8>],
        version: &VersionEntry,
        role: &str,
    ) -> Option<(ProxyIndex, SidecarContent)> {
        let (_, mut c) = self.best_sidecar(records, version, role)?;
        let index = ProxyIndex::decode(&std::mem::take(&mut c.payload)).ok()?;
        Some((index, c))
    }

    /// The checked scrub sheet of a version, with the size of one picture.
    pub fn scrub_sheet(
        &self,
        records: &[Vec<u8>],
        version: &VersionEntry,
    ) -> Option<(ScrubSheet, SidecarContent)> {
        let (_, mut c) = self.best_sidecar(records, version, SCRUB)?;
        let sheet = ScrubSheet::decode(&std::mem::take(&mut c.payload)).ok()?;
        Some((sheet, c))
    }

    /// Opens piece `at` of a proxy. The index names the exact record, and
    /// the record passes the check of every derivative by itself.
    pub fn open_piece(
        &self,
        record: &[u8],
        version: &VersionEntry,
        index: &ProxyIndex,
        at: usize,
    ) -> Result<Vec<u8>> {
        let (digest, length) = index
            .pieces
            .get(at)
            .ok_or_else(|| ArchiveError::invalid("the proxy has no such piece"))?;
        if Digest::of(record) != *digest {
            return Err(ArchiveError::auth(
                "a proxy piece is not the one that its index names",
            ));
        }
        let o = self.check_sidecar(record, version)?;
        if ![PROXY_PIECE, PROXY_LOW_PIECE].contains(&o.sidecar.role.as_str()) {
            return Err(ArchiveError::invalid("the record is no proxy piece"));
        }
        let c = self.sidecar_content(&o.sidecar)?;
        if c.payload.len() as u64 != *length {
            return Err(ArchiveError::auth("a proxy piece has another length"));
        }
        Ok(c.payload)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recording_of_a_camera_is_a_video() {
        for name in [
            "00012.MTS",
            "a.m2ts",
            "old.3gp",
            "trip.mkv",
            "a.wmv",
            "b.mpg",
        ] {
            assert_eq!(
                recipe_for(name.as_bytes(), ""),
                Some(VIDEO_POSTER),
                "{name}"
            );
        }
        // As often a program as a recording.
        assert_eq!(recipe_for(b"index.ts", ""), None);
    }

    #[test]
    fn a_scrub_sheet_round_trips_and_refuses_odd_measures() {
        let sheet = ScrubSheet {
            duration_ms: 90_500,
            step_ms: 1000,
            columns: 10,
            pictures: 91,
            image: b"jpeg".to_vec(),
        };
        assert_eq!(ScrubSheet::decode(&sheet.encode()).unwrap(), sheet);
        let none = ScrubSheet::default();
        assert_eq!(ScrubSheet::decode(&none.encode()).unwrap(), none);
        type Spoil = fn(&mut ScrubSheet);
        let spoils: [Spoil; 5] = [
            |s| s.columns = 0,
            |s| s.columns = 11,
            |s| s.pictures = SCRUB_PICTURES + 1,
            |s| s.step_ms = 0,
            |s| s.image.clear(),
        ];
        for spoil in spoils {
            let mut bad = sheet.clone();
            spoil(&mut bad);
            assert!(ScrubSheet::decode(&bad.encode()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_proxy_index_round_trips_and_refuses_odd_lengths() {
        let mut i = ProxyIndex {
            duration_ms: 90_500,
            pieces: vec![
                (Digest::of(b"a"), PIECE_BYTES as u64),
                (Digest::of(b"b"), 7),
            ],
        };
        assert_eq!(ProxyIndex::decode(&i.encode()).unwrap(), i);
        assert_eq!(i.size(), PIECE_BYTES as u64 + 7);
        for bad in [0, PIECE_BYTES as u64 + 1] {
            i.pieces[1].1 = bad;
            assert!(ProxyIndex::decode(&i.encode()).is_err());
        }
        let none = ProxyIndex::default();
        assert_eq!(ProxyIndex::decode(&none.encode()).unwrap(), none);
    }
}
