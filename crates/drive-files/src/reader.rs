//! Verified reads of small ranges with bounded memory. A segment is fetched
//! once for the reads that follow each other, and every window is checked
//! against the authenticated version before a byte of it leaves.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use drive_archive::catalog::VersionEntry;
use drive_archive::crypto::Identity;
use drive_archive::model::ManifestSecret;
use drive_archive::Id;
use drive_client::Session;

use crate::flight::Flight;
use crate::vault::Result;

/// Segments are up to 64 MiB; these are ciphertext.
const SEGMENTS: usize = 3;
/// Windows are 1 MiB.
const WINDOWS: usize = 48;
/// Manifests, whose window hashes take 32 bytes for each MiB of a file.
const MANIFESTS: usize = 64;
/// Sizes and times of versions that are kept.
const FACTS: usize = 200_000;

/// What a version says of its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    pub size: u64,
    pub mtime_ns: i64,
    pub digest: [u8; 32],
}

pub struct Reader {
    manifests: Flight<Id, Arc<(ManifestSecret, Identity)>>,
    segments: Flight<Id, Arc<Vec<u8>>>,
    windows: Flight<(Id, u64), Arc<Vec<u8>>>,
    facts: Mutex<HashMap<Id, Facts>>,
}

impl Default for Reader {
    fn default() -> Self {
        Self {
            manifests: Flight::new(MANIFESTS),
            segments: Flight::new(SEGMENTS),
            windows: Flight::new(WINDOWS),
            facts: Mutex::default(),
        }
    }
}

impl Reader {
    fn secret(&self, s: &Session, v: &VersionEntry) -> Result<Arc<(ManifestSecret, Identity)>> {
        self.manifests
            .get(&v.version_id, || opened(s, v).map(Arc::new))
    }

    /// The size and the modified time of a version.
    pub fn facts(&self, s: &Session, v: &VersionEntry) -> Result<(u64, i64)> {
        self.whole(s, v).map(|f| (f.size, f.mtime_ns))
    }

    pub fn whole(&self, s: &Session, v: &VersionEntry) -> Result<Facts> {
        if let Some(f) = self.facts.lock().expect("facts").get(&v.version_id) {
            return Ok(*f);
        }
        let (secret, _) = opened(s, v)?;
        let f = Facts {
            size: secret.size,
            mtime_ns: secret.mtime_ns,
            digest: secret.file_digest.0,
        };
        let mut facts = self.facts.lock().expect("facts");
        if facts.len() >= FACTS {
            facts.clear();
        }
        facts.insert(v.version_id, f);
        Ok(f)
    }

    /// Up to `len` bytes at `offset`; fewer only at the end of the version.
    pub fn read(&self, s: &Session, v: &VersionEntry, offset: u64, len: u64) -> Result<Vec<u8>> {
        let secret = self.secret(s, v)?;
        let (size, window) = (secret.0.size, secret.0.window_bytes.max(1));
        let end = size.min(offset.saturating_add(len));
        let mut out = Vec::with_capacity(end.saturating_sub(offset) as usize);
        let mut at = offset;
        while at < end {
            let number = at / window;
            let plain = self.windows.get(&(v.version_id, number), || {
                let m = s.archive.version_manifest(v, &s.history)?;
                let from = number * window;
                let fetch = |seg: &drive_archive::model::SegmentRef| {
                    self.segments.get(&seg.object_id, || {
                        let got = s.archive.fetch_segment(seg);
                        got.into_bytes(&seg.object_id).map(Arc::new)
                    })
                };
                let len = window.min(size - from);
                s.archive
                    .read_range_with(m, &secret.0, &secret.1, from, len, &fetch)
                    .map(Arc::new)
            })?;
            let from = (at % window) as usize;
            let to = plain.len().min(from + (end - at) as usize);
            out.extend_from_slice(&plain[from..to]);
            at += (to - from) as u64;
        }
        Ok(out)
    }
}

fn opened(s: &Session, v: &VersionEntry) -> Result<(ManifestSecret, Identity)> {
    let m = s.archive.version_manifest(v, &s.history)?;
    let key = s.archive.version_key(m, &s.device_keyring())?;
    let secret = m.manifest.open_secret(&key)?;
    Ok((secret, key))
}
