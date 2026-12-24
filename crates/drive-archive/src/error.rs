//! Errors of the archive layer. Each error has a kind that maps to one
//! outcome of the recovery reader.

use std::fmt;

/// The class of an archive error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ErrorKind {
    /// The bytes do not have the form of the format.
    Malformed,
    /// The record needs a format version or a critical field that this code
    /// does not know.
    Unsupported,
    /// A signature, digest or authenticated decryption failed.
    Authentication,
    /// The key does not open the record.
    WrongKey,
    /// A storage source could not be read.
    Access,
    /// A required object or record is not present.
    Missing,
    /// A rule of the catalog or the history is broken.
    Invalid,
    /// The verified history revoked every grant of this device.
    Removed,
}

/// An error of the archive layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveError {
    pub kind: ErrorKind,
    pub message: String,
}

impl ArchiveError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
    pub fn malformed(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Malformed, message)
    }
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unsupported, message)
    }
    pub fn auth(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Authentication, message)
    }
    pub fn wrong_key(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::WrongKey, message)
    }
    pub fn access(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Access, message)
    }
    pub fn missing(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Missing, message)
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Invalid, message)
    }

    /// Adds context in front of the message.
    pub fn context(mut self, context: impl fmt::Display) -> Self {
        self.message = format!("{context}: {}", self.message);
        self
    }
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ArchiveError {}

pub type Result<T> = std::result::Result<T, ArchiveError>;
