//! The record frame: header, body and signature block.
//!
//! ```text
//! offset  size  field
//! 0       8     magic "DRVREC\r\n"
//! 8       2     format version, big-endian
//! 10      1     record type
//! 11      1     flags, always 0 in version 1
//! 12      4     body length L, big-endian
//! 16      L     body
//! 16+L    1     signature count S
//! 17+L    96*S  signatures: 32-byte Ed25519 public key, 64-byte signature
//! ```
//!
//! Each signature covers the context string `drive-archive:<type name>`, a
//! NUL byte, and the bytes from offset 0 to the end of the body.

use crate::crypto;
use crate::encoding::MAX_RECORD_BYTES;
use crate::error::{ArchiveError, Result};
use crate::{Digest, FORMAT_VERSION, READABLE_FORMAT_VERSIONS};

pub const MAGIC: &[u8; 8] = b"DRVREC\r\n";
pub const HEADER_BYTES: usize = 16;
pub const SIGNATURE_BYTES: usize = 96;
/// The most signatures on one record: one signer and witness cosignatures.
pub const MAX_SIGNATURES: usize = 32;

/// The kinds of record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RecordType {
    Bootstrap = 1,
    Segment = 2,
    Manifest = 3,
    Revision = 4,
    Snapshot = 5,
    Inventory = 6,
    Envelope = 7,
    Sidecar = 8,
    Checkpoint = 9,
}

impl RecordType {
    pub fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            1 => Self::Bootstrap,
            2 => Self::Segment,
            3 => Self::Manifest,
            4 => Self::Revision,
            5 => Self::Snapshot,
            6 => Self::Inventory,
            7 => Self::Envelope,
            8 => Self::Sidecar,
            9 => Self::Checkpoint,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Bootstrap => "bootstrap",
            Self::Segment => "segment",
            Self::Manifest => "manifest",
            Self::Revision => "revision",
            Self::Snapshot => "snapshot",
            Self::Inventory => "inventory",
            Self::Envelope => "envelope",
            Self::Sidecar => "sidecar",
            Self::Checkpoint => "checkpoint",
        }
    }

    /// The context string that a signature over this record type covers.
    pub fn context(self) -> Vec<u8> {
        let mut ctx = format!("drive-archive:{}", self.name()).into_bytes();
        ctx.push(0);
        ctx
    }
}

/// One signature in the signature block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signature {
    pub public_key: [u8; 32],
    pub signature: [u8; 64],
}

/// A parsed frame that borrows the record bytes.
#[derive(Clone, Debug)]
pub struct Frame<'a> {
    pub version: u16,
    pub record_type: RecordType,
    pub body: &'a [u8],
    /// The bytes that each signature covers after the context string.
    pub signed: &'a [u8],
    pub signatures: Vec<Signature>,
    /// The BLAKE3 digest of all record bytes, signatures included.
    pub digest: Digest,
}

impl Frame<'_> {
    /// The message that the signatures cover.
    pub fn message(&self) -> Vec<u8> {
        let mut msg = self.record_type.context();
        msg.extend_from_slice(self.signed);
        msg
    }

    /// Verifies the signature at `index` and returns its public key.
    pub fn verify(&self, index: usize) -> Result<[u8; 32]> {
        let sig = self.signatures.get(index).ok_or_else(|| {
            ArchiveError::auth(format!(
                "{} record has no signature {index}",
                self.record_type.name()
            ))
        })?;
        crypto::verify(&sig.public_key, &self.message(), &sig.signature)
            .map_err(|e| e.context(format!("{} record", self.record_type.name())))?;
        Ok(sig.public_key)
    }

    /// Verifies that the first signature is by `key`.
    pub fn verify_by(&self, key: &[u8; 32]) -> Result<()> {
        let signer = self.verify(0)?;
        if &signer != key {
            return Err(ArchiveError::auth(format!(
                "{} record is signed by an unexpected key",
                self.record_type.name()
            )));
        }
        Ok(())
    }
}

/// Reads only the record type and format version, before anything else.
pub fn peek(bytes: &[u8]) -> Result<(u16, u8)> {
    if bytes.len() < HEADER_BYTES || &bytes[..8] != MAGIC {
        return Err(ArchiveError::malformed("not an archive record"));
    }
    Ok((u16::from_be_bytes([bytes[8], bytes[9]]), bytes[10]))
}

/// Parses a record frame. The format version and record type are checked
/// before the body is read.
pub fn parse(bytes: &[u8]) -> Result<Frame<'_>> {
    let (version, raw_type) = peek(bytes)?;
    if !READABLE_FORMAT_VERSIONS.contains(&version) {
        return Err(ArchiveError::unsupported(format!(
            "record has archive format version {version}; this reader reads versions {READABLE_FORMAT_VERSIONS:?}"
        )));
    }
    let record_type = RecordType::from_u8(raw_type).ok_or_else(|| {
        ArchiveError::unsupported(format!(
            "unknown record type {raw_type} in format version {version}"
        ))
    })?;
    if bytes[11] != 0 {
        return Err(ArchiveError::unsupported(format!(
            "record flags {:#04x} are not known",
            bytes[11]
        )));
    }
    let body_len = u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    let limit = match record_type {
        RecordType::Segment => crypto::MAX_SEGMENT_CIPHERTEXT,
        _ => MAX_RECORD_BYTES,
    };
    if body_len > limit {
        return Err(ArchiveError::malformed(format!(
            "{} body of {body_len} bytes exceeds the limit of {limit}",
            record_type.name()
        )));
    }
    let end = HEADER_BYTES + body_len;
    if bytes.len() < end + 1 {
        return Err(ArchiveError::malformed(format!(
            "{} record is truncated",
            record_type.name()
        )));
    }
    let count = bytes[end] as usize;
    if count > MAX_SIGNATURES {
        return Err(ArchiveError::malformed(format!(
            "{count} signatures exceed the limit of {MAX_SIGNATURES}"
        )));
    }
    let expected = end + 1 + count * SIGNATURE_BYTES;
    if bytes.len() != expected {
        return Err(ArchiveError::malformed(format!(
            "{} record has {} bytes, its frame says {expected}",
            record_type.name(),
            bytes.len()
        )));
    }
    let mut signatures = Vec::with_capacity(count);
    for i in 0..count {
        let at = end + 1 + i * SIGNATURE_BYTES;
        let mut public_key = [0u8; 32];
        let mut signature = [0u8; 64];
        public_key.copy_from_slice(&bytes[at..at + 32]);
        signature.copy_from_slice(&bytes[at + 32..at + 96]);
        signatures.push(Signature {
            public_key,
            signature,
        });
    }
    Ok(Frame {
        version,
        record_type,
        body: &bytes[HEADER_BYTES..end],
        signed: &bytes[..end],
        signatures,
        digest: Digest::of(bytes),
    })
}

/// Builds the unsigned part of a record: header and body.
pub fn frame(record_type: RecordType, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_BYTES + body.len() + 1 + SIGNATURE_BYTES);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_be_bytes());
    out.push(record_type as u8);
    out.push(0);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// Builds a complete record signed by each key in order.
pub fn seal(record_type: RecordType, body: &[u8], signers: &[&crypto::SigningKey]) -> Vec<u8> {
    let mut out = frame(record_type, body);
    let mut msg = record_type.context();
    msg.extend_from_slice(&out);
    out.push(signers.len() as u8);
    for signer in signers {
        out.extend_from_slice(&signer.public());
        out.extend_from_slice(&signer.sign(&msg));
    }
    out
}

/// Builds an unsigned record, such as a data segment.
pub fn unsigned(record_type: RecordType, body: &[u8]) -> Vec<u8> {
    let mut out = frame(record_type, body);
    out.push(0);
    out
}

/// The reason why a record was refused. Damage can look like a field or an
/// algorithm of a newer writer, so only a record whose signature verifies is
/// called unsupported.
pub fn refusal(bytes: &[u8], e: ArchiveError) -> ArchiveError {
    match (e.kind, parse(bytes)) {
        (crate::error::ErrorKind::Unsupported, Ok(frame)) => frame.verify(0).err().unwrap_or(e),
        _ => e,
    }
}

/// Appends a cosignature to a complete record.
pub fn cosign(record: &[u8], signer: &crypto::SigningKey) -> Result<Vec<u8>> {
    let frame = parse(record)?;
    let mut sigs = frame.signatures.clone();
    sigs.push(Signature {
        public_key: signer.public(),
        signature: signer.sign(&frame.message()),
    });
    let mut out = frame.signed.to_vec();
    out.push(sigs.len() as u8);
    for sig in sigs {
        out.extend_from_slice(&sig.public_key);
        out.extend_from_slice(&sig.signature);
    }
    Ok(out)
}
