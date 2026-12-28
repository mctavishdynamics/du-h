//! What a client lends the converter of a server, and what comes back. The
//! service passes both on and can open neither.
//!
//! A grant, with the field encoding of the archive format: 1 vault id (id), 2
//! version id (id), 3 digest of the manifest (digest), 4 the version key
//! (bytes), 5 the public key for the answers (text), 6 the most lines of the
//! picture (u64), or 0 for the sound alone. It is age ciphertext for the key that the converter made
//! when it started. The facts: 1 length in milliseconds (u64), 2 width (u64),
//! 3 height (u64), 4 the type for a media source (text), 5 pictures in a
//! thousand seconds (u64). Of a sound, 2, 3 and 5 are 0. The facts and each piece are age ciphertext for the public key of the grant.

use drive_archive::crypto::{self, Identity, Recipient};
use drive_archive::encoding::{decode, Encoder};
use drive_archive::{ArchiveError, Digest, Id};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, ArchiveError>;

/// The most that a grant takes, in bytes.
pub const GRANT_BYTES: usize = 4 << 10;
/// The most that one encrypted piece takes.
pub const PIECE_BYTES: usize = 32 << 20;

/// The heights that a person can choose.
pub const HEIGHTS: [u64; 2] = [720, 360];
/// In the place of a height: only the sound comes back.
pub const SOUND: u64 = 0;

pub struct Grant {
    pub vault: Id,
    pub version: Id,
    pub manifest: Digest,
    pub key: Identity,
    pub reply: Recipient,
    pub lines: u64,
}

impl Grant {
    pub fn seal(&self, converter: &Recipient) -> Vec<u8> {
        let mut e = Encoder::new();
        e.field(1, &self.vault.0)
            .field(2, &self.version.0)
            .field(3, &self.manifest.0)
            .bytes(4, &self.key.secret_bytes())
            .text(5, &self.reply.text())
            .u64(6, self.lines);
        crypto::seal(&Zeroizing::new(e.finish()), &[converter])
    }

    pub fn open(sealed: &[u8], converter: &Identity) -> Result<Self> {
        let plain = crypto::open(sealed, &[converter], GRANT_BYTES)?;
        let f = decode(&plain, "grant of a conversion")?;
        f.check_known(&[1, 2, 3, 4, 5, 6])?;
        let key = std::str::from_utf8(f.bytes(4)?)
            .map_err(|_| ArchiveError::malformed("the version key is no text"))?;
        let lines = f.u64(6)?;
        if lines != SOUND && !HEIGHTS.contains(&lines) {
            return Err(ArchiveError::invalid("the grant asks for another height"));
        }
        Ok(Self {
            vault: f.id(1)?,
            version: f.id(2)?,
            manifest: f.digest(3)?,
            key: Identity::parse(key)?,
            reply: Recipient::parse(f.text(5)?)?,
            lines,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub milliseconds: u64,
    pub width: u64,
    pub height: u64,
    pub content_type: String,
    pub rate: u64,
}

impl Facts {
    pub fn seal(&self, to: &Recipient) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u64(1, self.milliseconds)
            .u64(2, self.width)
            .u64(3, self.height)
            .text(4, &self.content_type)
            .u64(5, self.rate);
        crypto::seal(&e.finish(), &[to])
    }

    pub fn open(sealed: &[u8], key: &Identity) -> Result<Self> {
        let plain = crypto::open(sealed, &[key], GRANT_BYTES)?;
        let f = decode(&plain, "facts of a conversion")?;
        f.check_known(&[1, 2, 3, 4, 5])?;
        Ok(Self {
            milliseconds: f.u64(1)?,
            width: f.u64(2)?,
            height: f.u64(3)?,
            content_type: f.text(4)?.to_string(),
            rate: f.u64(5)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_converter_opens_a_grant() {
        let (converter, reply) = (Identity::generate(), Identity::generate());
        let grant = Grant {
            vault: Id::random(),
            version: Id::random(),
            manifest: Digest::of(b"a manifest"),
            key: Identity::generate(),
            reply: reply.recipient(),
            lines: 360,
        };
        let sealed = grant.seal(&converter.recipient());
        assert!(sealed.len() < GRANT_BYTES);
        let back = Grant::open(&sealed, &converter).unwrap();
        assert_eq!(back.key.recipient(), grant.key.recipient());
        assert_eq!((back.version, back.lines), (grant.version, 360));
        assert!(Grant::open(&sealed, &Identity::generate()).is_err());
        let song = Grant {
            lines: SOUND,
            ..grant
        };
        let sealed = song.seal(&converter.recipient());
        assert_eq!(Grant::open(&sealed, &converter).unwrap().lines, SOUND);
        let odd = Grant {
            lines: 5000,
            ..song
        };
        assert!(Grant::open(&odd.seal(&converter.recipient()), &converter).is_err());

        let facts = Facts {
            milliseconds: 61_500,
            width: 640,
            height: 360,
            content_type: "video/mp4".into(),
            rate: 23_976,
        };
        let sealed = facts.seal(&reply.recipient());
        assert_eq!(Facts::open(&sealed, &reply).unwrap(), facts);
        assert!(Facts::open(&sealed, &converter).is_err());
    }
}
