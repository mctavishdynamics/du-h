//! Opaque identifiers and digests.

use std::fmt;

use crate::error::{ArchiveError, Result};

/// A random opaque identifier of 16 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Id(pub [u8; 16]);

impl Id {
    /// The all-zero identifier. It marks "no identifier" where the format
    /// permits that, such as the parent of the root node.
    pub const ZERO: Id = Id([0; 16]);

    /// Makes a fresh random identifier from the operating system.
    pub fn random() -> Self {
        let mut bytes = [0u8; 16];
        getrandom::getrandom(&mut bytes).expect("operating system randomness");
        Id(bytes)
    }

    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        let array: [u8; 16] = bytes.try_into().map_err(|_| {
            ArchiveError::malformed(format!("identifier has {} bytes, not 16", bytes.len()))
        })?;
        Ok(Id(array))
    }

    pub fn hex(&self) -> String {
        hex::encode(self.0)
    }

    pub fn parse_hex(text: &str) -> Result<Self> {
        let bytes = hex::decode(text)
            .map_err(|_| ArchiveError::malformed(format!("not a hex identifier: {text}")))?;
        Self::from_slice(&bytes)
    }

    pub fn is_zero(&self) -> bool {
        self.0 == [0; 16]
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Id({})", self.hex())
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

/// A BLAKE3-256 digest.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Digest(pub [u8; 32]);

impl Digest {
    pub fn of(bytes: &[u8]) -> Self {
        Digest(*blake3::hash(bytes).as_bytes())
    }

    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        let array: [u8; 32] = bytes.try_into().map_err(|_| {
            ArchiveError::malformed(format!("digest has {} bytes, not 32", bytes.len()))
        })?;
        Ok(Digest(array))
    }

    pub fn hex(&self) -> String {
        hex::encode(self.0)
    }

    pub fn short(&self) -> String {
        hex::encode(&self.0[..6])
    }

    pub fn parse_hex(text: &str) -> Result<Self> {
        let bytes = hex::decode(text)
            .map_err(|_| ArchiveError::malformed(format!("not a hex digest: {text}")))?;
        Self::from_slice(&bytes)
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({})", self.hex())
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

/// The digest of empty input.
pub fn empty_digest() -> Digest {
    Digest::of(&[])
}
