//! A ZIP file of the vault that a person lets the server unzip. Its version key
//! came sealed with a look or an order, and goes with it. The encrypted
//! segments come from the service, through the ticket of that look or order.

use std::io;
use std::sync::{Arc, Mutex};

use drive_archive::archive::Archive;
use drive_archive::crypto::{Identity, MAX_SEGMENT_CIPHERTEXT};
use drive_archive::encoding::MAX_RECORD_BYTES;
use drive_archive::model::{Manifest, ManifestSecret, OpenedManifest, SegmentRef};
use drive_archive::{ArchiveError, Digest, Id};
use drive_protocol::fetch;

use crate::web::{tell, Reason};

const UNREAD: Reason = "storedUnread";
/// What is decrypted at once.
const CHUNK: u64 = 8 << 20;

type Get<'a> = Box<dyn Fn(&str, usize) -> Result<Vec<u8>, Reason> + 'a>;

pub struct Stored<'a> {
    get: Get<'a>,
    manifest: OpenedManifest,
    secret: ManifestSecret,
    key: Identity,
    /// The segment that was read last, encrypted.
    kept: Mutex<Option<(Id, Arc<Vec<u8>>)>>,
    held: (u64, Vec<u8>),
    pub at: u64,
}

impl<'a> Stored<'a> {
    /// `get` gives the manifest, or an encrypted segment by its identifier.
    pub fn open(
        of: &fetch::Stored,
        get: impl Fn(&str, usize) -> Result<Vec<u8>, Reason> + 'a,
    ) -> Result<Self, Reason> {
        let bytes = get("manifest", MAX_RECORD_BYTES)?;
        let opened = || -> Result<_, ArchiveError> {
            let key = Identity::parse(&of.key)?;
            if Digest::of(&bytes) != Digest::parse_hex(&of.manifest)? {
                return Err(ArchiveError::invalid("another manifest"));
            }
            let manifest = Manifest::open(&bytes)?;
            let m = &manifest.manifest;
            if m.vault_id != Id::parse_hex(&of.vault)?
                || m.version_id != Id::parse_hex(&of.version)?
            {
                return Err(ArchiveError::invalid("another version"));
            }
            let secret = m.open_secret(&key)?;
            Ok((manifest, secret, key))
        };
        let (manifest, secret, key) = opened().map_err(|_| UNREAD)?;
        Ok(Self {
            get: Box::new(get),
            manifest,
            secret,
            key,
            kept: Mutex::default(),
            held: (0, Vec::new()),
            at: 0,
        })
    }

    pub fn size(&self) -> u64 {
        self.secret.size
    }

    /// Reads and verifies a range.
    pub fn read(&self, at: u64, n: u64) -> Result<Vec<u8>, Reason> {
        // Why the service gave nothing, such as a cancel.
        let why = Mutex::new(UNREAD);
        let segment = |s: &SegmentRef| {
            let mut kept = self.kept.lock().expect("segment");
            if let Some((_, b)) = kept.as_ref().filter(|k| k.0 == s.object_id) {
                return Ok(b.clone());
            }
            let most = MAX_SEGMENT_CIPHERTEXT + (64 << 10);
            let bytes = (self.get)(&s.object_id.hex(), most).map_err(|e| {
                *why.lock().expect("reason") = e;
                ArchiveError::missing("a segment")
            })?;
            let bytes = Arc::new(bytes);
            *kept = Some((s.object_id, bytes.clone()));
            Ok(bytes)
        };
        Archive::read_opened_range(&self.manifest, &self.secret, &self.key, at, n, &segment)
            .map_err(|_| *why.lock().expect("reason"))
    }

    /// Reads on from `at`.
    pub fn read_some(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.size() || out.is_empty() {
            return Ok(0);
        }
        let (from, all) = (self.held.0, self.held.1.len() as u64);
        if self.at < from || self.at >= from + all {
            // From the start of a window, so that none is verified twice.
            let from = self.at - self.at % self.secret.window_bytes;
            let n = CHUNK.max(self.secret.window_bytes).min(self.size() - from);
            self.held = (from, self.read(from, n).map_err(tell)?);
        }
        let rest = &self.held.1[(self.at - self.held.0) as usize..];
        let n = rest.len().min(out.len());
        out[..n].copy_from_slice(&rest[..n]);
        self.at += n as u64;
        Ok(n)
    }
}
