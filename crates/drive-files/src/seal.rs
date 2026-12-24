//! Seals the rows that this crate keeps on the disk, which hold names and
//! keys. Each row is bound to its place, so that none can stand for another.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{de::DeserializeOwned, Serialize};

const NONCE: usize = 24;

#[derive(Clone)]
pub struct Sealer(XChaCha20Poly1305);

impl Sealer {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(XChaCha20Poly1305::new(key.into()))
    }

    pub fn seal<T: Serialize>(&self, place: &str, what: &T) -> Vec<u8> {
        let plain = serde_json::to_vec(what).expect("a row serializes");
        let nonce = random::<NONCE>();
        let payload = Payload {
            msg: &plain,
            aad: place.as_bytes(),
        };
        let sealed = self.0.encrypt(XNonce::from_slice(&nonce), payload);
        [&nonce[..], &sealed.expect("a row fits")].concat()
    }

    pub fn open<T: DeserializeOwned>(&self, place: &str, sealed: &[u8]) -> Option<T> {
        let (nonce, msg) = sealed.split_at_checked(NONCE)?;
        let aad = place.as_bytes();
        let payload = Payload { msg, aad };
        let plain = self.0.decrypt(XNonce::from_slice(nonce), payload).ok()?;
        serde_json::from_slice(&plain).ok()
    }
}

pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    for part in out.chunks_mut(16) {
        part.copy_from_slice(&drive_archive::Id::random().0[..part.len()]);
    }
    out
}

/// The key for what this crate keeps on the disk, from a secret of the
/// device.
pub fn key_from(secret: &[u8]) -> [u8; 32] {
    blake3::derive_key("drive 2026-12 local files v1", secret)
}
