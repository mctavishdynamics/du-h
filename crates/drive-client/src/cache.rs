//! What a device keeps of a vault between two unlocks: the records that it
//! verified, the catalog that it replayed and its head. With these an unlock
//! reads only what is new. The platform writes the bytes where it chooses.
//!
//! The bytes are sealed with a key that comes from the signing key of the
//! device, so nobody else can read or make them. They stand for the work of
//! verifying, and for nothing else: the last verified head is in the device
//! state, and a cache that ends before it, or that does not pass through it,
//! is of no use. Whoever opens one goes on from it with what the store shows,
//! under every rule of a running session, and reads everything when that does
//! not follow.
//!
//! ```text
//! header   "DRVCACHE", version 1, 16 random bytes
//! frame    length (4 bytes, big-endian), nonce (24 bytes), sealed bytes
//! ```
//!
//! Frames are XChaCha20-Poly1305 over the header and the index of the frame,
//! so none can be moved, repeated or taken from another cache. The end is a
//! frame that names the head; what follows the last of these was cut off
//! while it was written, and does not count.

use std::sync::Arc;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use drive_archive::archive::Archive;
use drive_archive::catalog::Catalog;
use drive_archive::source::Mark;
use drive_archive::{Digest, Id};
use zeroize::Zeroizing;

use crate::state::{self, DeviceState};
use crate::{Clock, Session, Store};

const MAGIC: &[u8; 8] = b"DRVCACHE";
const VERSION: u8 = 1;
const HEADER: usize = 25;
const NONCE: usize = 24;
/// About how many bytes of records go into one frame.
const FRAME: usize = 1 << 20;
/// The largest frame that is read.
const LIMIT: usize = 1 << 27;

const RECORDS: u8 = 1;
const CATALOG: u8 = 2;
const HEAD: u8 = 3;

/// What the platform has to do so that the cache is that of a session.
pub enum Write {
    Nothing,
    /// These bytes replace everything.
    Whole(Vec<u8>),
    /// These bytes go to the end.
    More(Vec<u8>),
}

/// The cache of one device, as far as it was written.
pub struct Cache {
    key: Zeroizing<[u8; 32]>,
    header: [u8; HEADER],
    /// The index of the next frame.
    next: u64,
    /// How far the store of the session is in it. None before the first
    /// bytes.
    mark: Option<Mark>,
    head: u64,
    /// The records at the last whole write, and those that came since.
    records: usize,
    added: usize,
}

/// A cache that was read.
pub struct Opened {
    pub cache: Cache,
    /// The vault as the device left it. It is not the present state: the
    /// caller goes on from it with [`Session::open_on`].
    pub session: Session,
    /// The bytes that count. The platform cuts off what follows them.
    pub length: usize,
}

#[derive(Default)]
struct Content {
    records: Vec<(String, Arc<Vec<u8>>)>,
    parts: Vec<Vec<u8>>,
    head: Option<(u64, Digest)>,
}

impl Cache {
    pub fn new(state: &DeviceState) -> Option<Self> {
        let mut h = blake3::Hasher::new_derive_key("drive device cache v1");
        h.update(&*Zeroizing::new(state::seed(&state.device_seed).ok()?));
        h.update(&state.vault().0);
        Some(Self {
            key: Zeroizing::new(*h.finalize().as_bytes()),
            header: [0; HEADER],
            next: 0,
            mark: None,
            head: 0,
            records: 0,
            added: 0,
        })
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new((&*self.key).into())
    }

    fn bound(&self, index: u64) -> [u8; HEADER + 8] {
        let mut out = [0; HEADER + 8];
        out[..HEADER].copy_from_slice(&self.header);
        out[HEADER..].copy_from_slice(&index.to_be_bytes());
        out
    }

    fn put(&mut self, out: &mut Vec<u8>, kind: u8, content: &[u8]) {
        let mut plain = Zeroizing::new(Vec::with_capacity(content.len() + 1));
        plain.push(kind);
        plain.extend_from_slice(content);
        let mut nonce = [0u8; NONCE];
        nonce[..16].copy_from_slice(&Id::random().0);
        nonce[16..].copy_from_slice(&Id::random().0[..8]);
        let aad = self.bound(self.next);
        let payload = Payload {
            msg: &plain,
            aad: &aad,
        };
        let sealed = self
            .cipher()
            .encrypt(XNonce::from_slice(&nonce), payload)
            .expect("sealing in memory");
        out.extend_from_slice(&(sealed.len() as u32).to_be_bytes());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        self.next += 1;
    }

    /// What to write so that the cache is that of `s`. A write that failed
    /// makes the cache useless; the caller starts again with a new one.
    pub fn write(&mut self, s: &Session) -> Write {
        let head = s.head();
        let last = (s.state.last_head_number, s.state.head_digest());
        // A session that stops, or whose store holds more than good records,
        // is read whole at every unlock.
        let (Some(until), [source], None, true) = (
            s.archive.plain_until(),
            &s.archive.sources[..],
            &s.stopped,
            head == last,
        ) else {
            return Write::Nothing;
        };
        let count = |from: usize| until.count.saturating_sub(from);
        let from = self.mark.filter(|m| {
            m.of == until.of && self.added + count(m.count) <= 256.max(self.records / 16)
        });
        if from == Some(until) && self.head == head.0 {
            return Write::Nothing;
        }
        // The source can be ahead of what this session verified.
        let Some((mut keys, _)) = source.added(from) else {
            return Write::Nothing;
        };
        keys.truncate(count(from.map_or(0, |m| m.count)));
        let mut out = Vec::new();
        if from.is_none() {
            self.header[..8].copy_from_slice(MAGIC);
            self.header[8] = VERSION;
            self.header[9..].copy_from_slice(&Id::random().0);
            self.next = 0;
            out.extend_from_slice(&self.header);
            for part in s.catalog.parts() {
                self.put(&mut out, CATALOG, &part);
            }
        }
        let mut frame = Vec::new();
        for key in &keys {
            let Ok(Some(bytes)) = source.get(key, LIMIT) else {
                self.mark = None;
                return Write::Nothing;
            };
            for part in [key.as_bytes(), &bytes] {
                frame.extend_from_slice(&(part.len() as u32).to_be_bytes());
                frame.extend_from_slice(part);
            }
            if frame.len() >= FRAME {
                self.put(&mut out, RECORDS, &frame);
                frame.clear();
            }
        }
        if !frame.is_empty() {
            self.put(&mut out, RECORDS, &frame);
        }
        let mut end = head.0.to_be_bytes().to_vec();
        end.extend_from_slice(&head.1 .0);
        self.put(&mut out, HEAD, &end);
        (self.mark, self.head) = (Some(until), head.0);
        if from.is_none() {
            (self.records, self.added) = (keys.len(), 0);
            Write::Whole(out)
        } else {
            self.added += keys.len();
            Write::More(out)
        }
    }

    /// Opens what a device kept, for the store that it asks from now on.
    /// None when it was changed, belongs to somebody else, or is older than
    /// the head that this device verified last.
    pub fn open(
        bytes: &[u8],
        store: Arc<dyn Store>,
        state: DeviceState,
        clock: Clock,
    ) -> Option<Opened> {
        let mut cache = Self::new(&state)?;
        let (content, length, records) = cache.read(bytes)?;
        let head = content.head?;
        if head.0 < state.last_head_number {
            return None;
        }
        let catalog = Catalog::from_parts(&content.parts).ok()?;
        let anchor = state::seed(&state.trust_anchor).ok()?;
        let plain = content.records.iter().map(|(_, b)| &b[..]);
        let archive = Archive::reopen(plain, state.vault(), &anchor).ok()?;
        let mut session = Session::reopen(store.clone(), archive, catalog, state, clock).ok()?;
        if session.head() != head {
            return None;
        }
        let count = content.records.len();
        let (source, mark) = store.resume(content.records, &session.archive, head)?;
        Arc::make_mut(&mut session.archive).attach(source, mark);
        cache.mark = Some(mark);
        cache.head = head.0;
        (cache.records, cache.added) = (records, count - records);
        Some(Opened {
            cache,
            session,
            length,
        })
    }

    /// The content up to the last head, the length of that, and the count of
    /// records at the last whole write.
    fn read(&mut self, bytes: &[u8]) -> Option<(Content, usize, usize)> {
        self.header.copy_from_slice(bytes.get(..HEADER)?);
        if &self.header[..8] != MAGIC || self.header[8] != VERSION {
            return None;
        }
        let cipher = self.cipher();
        let mut c = Content::default();
        let (mut at, mut index) = (HEADER, 0u64);
        let (mut good, mut whole) = (None, None);
        while let Some((nonce, sealed)) = frame(&bytes[at..]) {
            let aad = self.bound(index);
            let payload = Payload {
                msg: sealed,
                aad: &aad,
            };
            let plain = cipher.decrypt(XNonce::from_slice(nonce), payload).ok()?;
            let plain = Zeroizing::new(plain);
            let (kind, content) = plain.split_first()?;
            match *kind {
                RECORDS => {
                    let mut rest = content;
                    while !rest.is_empty() {
                        let key = String::from_utf8(part(&mut rest)?.to_vec()).ok()?;
                        c.records.push((key, Arc::new(part(&mut rest)?.to_vec())));
                    }
                }
                CATALOG => c.parts.push(content.to_vec()),
                HEAD => {
                    let (number, digest) = content.split_first_chunk::<8>()?;
                    let head = (u64::from_be_bytes(*number), Digest(digest.try_into().ok()?));
                    let end = at + 4 + NONCE + sealed.len();
                    good = Some((c.records.len(), end, index + 1));
                    whole.get_or_insert(c.records.len());
                    c.head = Some(head);
                }
                _ => return None,
            }
            at += 4 + NONCE + sealed.len();
            index += 1;
        }
        let (records, length, next) = good?;
        c.records.truncate(records);
        self.next = next;
        Some((c, length, whole?))
    }
}

/// The nonce and the sealed bytes of the frame at the start, when all of it
/// is there.
fn frame(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let (len, rest) = bytes.split_first_chunk::<4>()?;
    let len = u32::from_be_bytes(*len) as usize;
    let (nonce, rest) = rest.split_at_checked(NONCE)?;
    Some((nonce, rest.get(..len)?))
}

fn part<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (len, after) = rest.split_first_chunk::<4>()?;
    let (part, after) = after.split_at_checked(u32::from_be_bytes(*len) as usize)?;
    *rest = after;
    Some(part)
}
