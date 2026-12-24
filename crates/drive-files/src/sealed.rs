//! A staging file that is encrypted from its first byte and can be written
//! at any place. It is a header with the length of the contents and one slot
//! for each block; a slot that was never written stands for zeros.
//!
//! ```text
//! header   nonce, sealed length, up to 128 bytes
//! slot     nonce (24 bytes), 64 KiB of sealed contents, tag (16 bytes)
//! ```
//!
//! The key belongs to this one file. Each slot is bound to its number.

use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{Tag, XChaCha20Poly1305, XNonce};

use drive_system::private::{self, At};

use crate::seal::random;

pub const BLOCK: u64 = 64 << 10;
const NONCE: usize = 24;
const TAG: usize = 16;
const SLOT: u64 = BLOCK + (NONCE + TAG) as u64;
const HEADER: u64 = 128;
const HEADER_USED: usize = NONCE + 8 + TAG;
/// The number of the header, which no block has.
const NO_BLOCK: u64 = u64::MAX;

pub struct Sealed {
    file: File,
    cipher: XChaCha20Poly1305,
    size: u64,
}

fn damaged() -> Error {
    Error::new(ErrorKind::InvalidData, "a staging file is damaged")
}

impl Sealed {
    /// A new, empty file that only the user can read, and its key.
    pub fn create(path: &Path) -> Result<(Self, [u8; 32])> {
        let key = random::<32>();
        let file = private::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)?;
        let mut s = Self {
            file,
            cipher: XChaCha20Poly1305::new((&key).into()),
            size: 0,
        };
        s.write_size(0)?;
        Ok((s, key))
    }

    pub fn open(path: &Path, key: &[u8; 32], write: bool) -> Result<Self> {
        let file = OpenOptions::new().read(true).write(write).open(path)?;
        let mut s = Self {
            file,
            cipher: XChaCha20Poly1305::new(key.into()),
            size: 0,
        };
        let mut head = [0; HEADER_USED];
        s.file.read_all_at(&mut head, 0).map_err(|_| damaged())?;
        s.open_part(NO_BLOCK, &mut head)?;
        s.size = u64::from_le_bytes(head[NONCE..NONCE + 8].try_into().expect("8 bytes"));
        Ok(s)
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn file(&self) -> &File {
        &self.file
    }

    pub fn sync(&self) -> Result<()> {
        self.file.sync_data()
    }

    /// Seals nonce, contents and tag in their place.
    fn seal_part(&self, number: u64, part: &mut [u8]) {
        let (nonce, rest) = part.split_at_mut(NONCE);
        nonce.copy_from_slice(&random::<NONCE>());
        let (body, tag) = rest.split_at_mut(rest.len() - TAG);
        let aad = number.to_le_bytes();
        let sealed = self
            .cipher
            .encrypt_in_place_detached(XNonce::from_slice(nonce), &aad, body);
        tag.copy_from_slice(&sealed.expect("a block fits"));
    }

    fn open_part(&self, number: u64, part: &mut [u8]) -> Result<()> {
        let (nonce, rest) = part.split_at_mut(NONCE);
        let (body, tag) = rest.split_at_mut(rest.len() - TAG);
        let aad = number.to_le_bytes();
        self.cipher
            .decrypt_in_place_detached(XNonce::from_slice(nonce), &aad, body, Tag::from_slice(tag))
            .map_err(|_| damaged())
    }

    fn write_size(&mut self, size: u64) -> Result<()> {
        let mut head = [0; HEADER_USED];
        head[NONCE..NONCE + 8].copy_from_slice(&size.to_le_bytes());
        self.seal_part(NO_BLOCK, &mut head);
        self.file.write_full_at(&head, 0)?;
        self.size = size;
        Ok(())
    }

    /// The slot of a block with its contents in the clear.
    fn block(&self, number: u64) -> Result<Vec<u8>> {
        let mut slot = vec![0; SLOT as usize];
        let at = HEADER + number * SLOT;
        let mut have = 0;
        while have < slot.len() {
            match self
                .file
                .read_some_at(&mut slot[have..], at + have as u64)?
            {
                0 => break,
                n => have += n,
            }
        }
        // A sealed block has a random nonce.
        if slot[..NONCE] == [0; NONCE] {
            slot.fill(0);
            return Ok(slot);
        }
        if have < slot.len() {
            return Err(damaged());
        }
        self.open_part(number, &mut slot)?;
        Ok(slot)
    }

    /// Reads up to the end of the contents.
    pub fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        let end = self.size.min(offset.saturating_add(buf.len() as u64));
        let mut at = offset;
        while at < end {
            let (number, from) = (at / BLOCK, at % BLOCK);
            let n = (BLOCK - from).min(end - at);
            let slot = self.block(number)?;
            let from = NONCE + from as usize;
            let to = (at - offset) as usize;
            buf[to..to + n as usize].copy_from_slice(&slot[from..from + n as usize]);
            at += n;
        }
        Ok(at.saturating_sub(offset) as usize)
    }

    pub fn write_at(&mut self, data: &[u8], offset: u64) -> Result<()> {
        let end = offset
            .checked_add(data.len() as u64)
            .filter(|e| *e < i64::MAX as u64 / 2)
            .ok_or(ErrorKind::FileTooLarge)?;
        let mut at = offset;
        while at < end {
            let (number, from) = (at / BLOCK, at % BLOCK);
            let n = (BLOCK - from).min(end - at);
            let mut slot = if n == BLOCK {
                vec![0; SLOT as usize]
            } else {
                self.block(number)?
            };
            let (from, src) = (NONCE + from as usize, (at - offset) as usize);
            slot[from..from + n as usize].copy_from_slice(&data[src..src + n as usize]);
            self.seal_part(number, &mut slot);
            self.file.write_full_at(&slot, HEADER + number * SLOT)?;
            at += n;
        }
        if end > self.size {
            self.write_size(end)?;
        }
        Ok(())
    }

    /// Cuts the contents or fills them up with zeros.
    pub fn set_size(&mut self, size: u64) -> Result<()> {
        if size < self.size {
            // What was cut off never comes back when the file grows again.
            let (last, keep) = (size / BLOCK, size % BLOCK);
            let mut whole = last;
            if keep > 0 {
                let mut slot = self.block(last)?;
                slot[NONCE + keep as usize..].fill(0);
                self.seal_part(last, &mut slot);
                // The length first: a stop in between leaves the old
                // contents within the new length.
                self.write_size(size)?;
                self.file.write_full_at(&slot, HEADER + last * SLOT)?;
                whole += 1;
            } else {
                self.write_size(size)?;
            }
            return self.file.set_len(HEADER + whole * SLOT);
        }
        self.write_size(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_the_same_as_a_plain_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        let (mut s, key) = Sealed::create(&path).unwrap();
        let mut plain: Vec<u8> = Vec::new();
        let mut seed = 7u64;
        let mut next = |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for round in 0..150u64 {
            if next(8) == 0 {
                let n = next(4 * BLOCK);
                s.set_size(n).unwrap();
                plain.resize(n as usize, 0);
            } else {
                let at = next(4 * BLOCK) as usize;
                let data = vec![(round % 255) as u8 + 1; next(BLOCK * 3 / 2) as usize];
                s.write_at(&data, at as u64).unwrap();
                if !data.is_empty() {
                    plain.resize(plain.len().max(at + data.len()), 0);
                    plain[at..at + data.len()].copy_from_slice(&data);
                }
            }
            if round % 10 == 0 {
                s = Sealed::open(&path, &key, true).unwrap();
            }
            assert_eq!(s.size(), plain.len() as u64);
            let (at, mut buf) = (next(4 * BLOCK), vec![0; next(2 * BLOCK) as usize]);
            let n = s.read_at(&mut buf, at).unwrap();
            let want = plain.get(at as usize..).unwrap_or_default();
            assert_eq!(buf[..n], want[..want.len().min(buf.len())], "round {round}");
        }
    }

    #[test]
    fn nothing_is_in_the_clear_and_no_block_can_be_moved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        let (mut s, key) = Sealed::create(&path).unwrap();
        s.write_at(&b"SECRET-WORDS ".repeat(20_000), 0).unwrap();
        let mut raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(12).any(|w| w == b"SECRET-WORDS"));
        assert!(Sealed::open(&path, &[1; 32], false).is_err());
        let (a, b) = (HEADER as usize, (HEADER + SLOT) as usize);
        let first = raw[a..b].to_vec();
        raw[b..b + SLOT as usize].copy_from_slice(&first);
        std::fs::write(&path, &raw).unwrap();
        let s = Sealed::open(&path, &key, false).unwrap();
        s.read_at(&mut [0; 10], 0).unwrap();
        assert!(s.read_at(&mut [0; 10], BLOCK).is_err());
    }
}
