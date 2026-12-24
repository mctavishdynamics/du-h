//! The control data of a headless worker. An owner device orders a worker to
//! run, to pause or to drain, and within which limits; a worker reports what
//! it does. Both are notes that the service keeps and relays, the latest of
//! each only. It sees for which worker a note is, who signed it and its
//! number, never what it says: that is encrypted for the scope access key,
//! and filled up to one size, so that its length says nothing either.
//!
//! A note, with the field encoding of the archive format: 1 vault id (id), 2
//! worker device (id), 3 signer device (id), 4 number (u64), 5 age ciphertext
//! for the scope access key of the body (bytes). The signature is Ed25519 by
//! the signer over the context of its kind and the encoded note. A body has
//! its content as tag 1 and as many zero bytes as it takes as tag 2.
//!
//! Orders are a convenience of the owner and no protection from a worker:
//! what a worker can read and sign is a matter of its grant.

use drive_archive::crypto::{self, Identity, Recipient, SigningKey};
use drive_archive::encoding::{decode, Encoder};
use drive_archive::{ArchiveError, Id};

type Result<T> = std::result::Result<T, ArchiveError>;

/// The most that a service takes, in bytes of the encoded note.
pub const NOTE_BYTES: usize = 8 << 10;
/// The size of every body before it is encrypted.
const BODY: usize = 3 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Order,
    Report,
}

impl Kind {
    fn context(self) -> &'static [u8] {
        match self {
            Self::Order => b"drive-worker-order:v1\0",
            Self::Report => b"drive-worker-report:v1\0",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Note {
    pub vault: Id,
    pub worker: Id,
    pub signer: Id,
    /// Of an order it only grows; of a report it is the time in seconds.
    pub number: u64,
    sealed: Vec<u8>,
}

impl Note {
    /// Seals and signs a note; returns it encoded, and the signature.
    pub fn write(
        kind: Kind,
        (vault, worker, signer): (Id, Id, Id),
        number: u64,
        content: &[u8],
        key: &SigningKey,
        scope_access: &Recipient,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        let mut body = Encoder::new();
        body.bytes(1, content);
        let fill = BODY
            .checked_sub(content.len())
            .ok_or_else(|| ArchiveError::invalid("the note of a worker is too long"))?;
        body.bytes(2, &vec![0; fill]);
        let mut e = Encoder::new();
        e.bytes(1, &vault.0)
            .bytes(2, &worker.0)
            .bytes(3, &signer.0)
            .u64(4, number)
            .bytes(5, &crypto::seal(&body.finish(), &[scope_access]));
        let encoded = e.finish();
        let signature = key.sign(&[kind.context(), &encoded].concat());
        Ok((encoded, signature.to_vec()))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let f = decode(bytes, "worker note")?;
        f.check_known(&[1, 2, 3, 4, 5])?;
        Ok(Self {
            vault: f.id(1)?,
            worker: f.id(2)?,
            signer: f.id(3)?,
            number: f.u64(4)?,
            sealed: f.bytes(5)?.to_vec(),
        })
    }

    pub fn verify(kind: Kind, encoded: &[u8], signature: &[u8], key: &[u8; 32]) -> Result<()> {
        let sig: [u8; 64] = signature
            .try_into()
            .map_err(|_| ArchiveError::malformed("the signature of a note is 64 bytes"))?;
        crypto::verify(key, &[kind.context(), encoded].concat(), &sig)
    }

    /// The content, with the keys of several access epochs.
    pub fn open(&self, scope_access: &[&Identity]) -> Result<Vec<u8>> {
        let body = crypto::open(&self.sealed, scope_access, 1 << 16)?;
        let f = decode(&body, "worker note body")?;
        f.check_known(&[1, 2])?;
        Ok(f.bytes(1)?.to_vec())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Takes jobs.
    #[default]
    Run,
    /// Stops the job in hand at once and takes none.
    Pause,
    /// Ends the job in hand and takes no other.
    Drain,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Pause => "pause",
            Self::Drain => "drain",
        }
    }
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Run, Self::Pause, Self::Drain]
            .into_iter()
            .find(|m| m.name() == name)
    }
}

/// The kinds of work that an owner chooses from.
pub const PREVIEWS: &str = "previews";
pub const VIDEO: &str = "video";
pub const INDEX: &str = "index";
pub const KINDS: [&str; 3] = [PREVIEWS, VIDEO, INDEX];

/// What a worker may use. Zero is no limit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// Some of `KINDS`; none of them named is all of them.
    pub kinds: Vec<String>,
    /// Processor cores of a decoder.
    pub cores: u64,
    /// Memory of a decoder.
    pub memory_mib: u64,
    /// Disk that one job may take.
    pub disk_mib: u64,
    /// The minutes of the day of the worker between which it takes jobs. Over
    /// midnight when the first is later; always when they are the same.
    pub from: u64,
    pub to: u64,
}

impl Limits {
    pub fn check(&self) -> Result<()> {
        let no = |what: &str| Err(ArchiveError::invalid(what));
        if self.kinds.iter().any(|k| !KINDS.contains(&k.as_str())) {
            return no("a kind of work is previews, video or index");
        }
        if self.from >= 1440 || self.to >= 1440 {
            return no("a time of the day is from 00:00 to 23:59");
        }
        if self.cores > 1024 {
            return no("a worker has at most 1024 cores");
        }
        if self.memory_mib != 0 && !(512..=1 << 24).contains(&self.memory_mib) {
            return no("a decoder needs at least 512 MiB of memory");
        }
        if self.disk_mib != 0 && !(1024..=1 << 32).contains(&self.disk_mib) {
            return no("a job needs at least 1024 MiB of disk");
        }
        Ok(())
    }

    pub fn allows(&self, kind: &str) -> bool {
        self.kinds.is_empty() || self.kinds.iter().any(|k| k == kind)
    }

    /// Whether the worker takes jobs at this minute of its day.
    pub fn is_time(&self, minute: u64) -> bool {
        match (self.from, self.to) {
            (a, b) if a == b => true,
            (a, b) if a < b => (a..b).contains(&minute),
            (a, b) => minute >= a || minute < b,
        }
    }
}

/// What an owner orders.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Order {
    pub mode: Mode,
    pub limits: Limits,
}

impl Order {
    pub fn encode(&self) -> Vec<u8> {
        let l = &self.limits;
        let mut e = Encoder::new();
        e.text(1, self.mode.name())
            .list(2, l.kinds.iter().map(|k| k.as_bytes().to_vec()))
            .u64(3, l.cores)
            .u64(4, l.memory_mib)
            .u64(5, l.disk_mib)
            .u64(6, l.from)
            .u64(7, l.to);
        e.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let f = decode(bytes, "worker order")?;
        f.check_known(&[1, 2, 3, 4, 5, 6, 7])?;
        let order = Self {
            mode: Mode::parse(f.text(1)?)
                .ok_or_else(|| ArchiveError::invalid("an order of an unknown kind"))?,
            limits: Limits {
                kinds: f
                    .list(2)?
                    .into_iter()
                    .map(|k| String::from_utf8_lossy(k).into_owned())
                    .collect(),
                cores: f.u64(3)?,
                memory_mib: f.u64(4)?,
                disk_mib: f.u64(5)?,
                from: f.u64(6)?,
                to: f.u64(7)?,
            },
        };
        order.limits.check()?;
        Ok(order)
    }
}

/// What a worker says of itself. It holds no name of a file and no identifier
/// of a version, for the owner reads it beside the names of devices only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The number of the order that it follows, or 0.
    pub order: u64,
    /// `working`, `idle`, `paused`, `drained`, `off-hours`.
    pub state: String,
    /// The kind of the job in hand, or nothing.
    pub doing: String,
    /// Since when it counts, in seconds.
    pub since: u64,
    /// For each of `KINDS`: jobs done and failed.
    pub done: [u64; 3],
    pub failed: [u64; 3],
    /// What it keeps on its disk for its work, and what is free there.
    pub cache_bytes: u64,
    pub free_bytes: u64,
    /// The load of the last minute for each hundred of its cores.
    pub load: u64,
    pub cores: u64,
    pub memory_free: u64,
    pub memory: u64,
    /// The graphics chip that encodes, or nothing.
    pub encoder: String,
    /// The clock of the worker against UTC: minutes behind it from 1440 on.
    pub offset: u64,
}

impl Report {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u64(1, self.order)
            .text(2, &self.state)
            .text(3, &self.doing)
            .u64(4, self.since);
        for (tag, n) in (5..).zip(self.done.iter().chain(&self.failed)) {
            e.u64(tag, *n);
        }
        e.u64(11, self.cache_bytes)
            .u64(12, self.free_bytes)
            .u64(13, self.load)
            .u64(14, self.cores)
            .u64(15, self.memory_free)
            .u64(16, self.memory)
            .text(17, &self.encoder)
            .u64(18, self.offset);
        e.finish()
    }

    /// Fields that a newer worker adds are left out.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let f = decode(bytes, "worker report")?;
        let word = |tag| -> Result<String> {
            let t: String = f.text(tag)?.chars().take(40).collect();
            Ok(t)
        };
        Ok(Self {
            order: f.u64(1)?,
            state: word(2)?,
            doing: word(3)?,
            since: f.u64(4)?,
            done: [f.u64(5)?, f.u64(6)?, f.u64(7)?],
            failed: [f.u64(8)?, f.u64(9)?, f.u64(10)?],
            cache_bytes: f.u64(11)?,
            free_bytes: f.u64(12)?,
            load: f.u64(13)?,
            cores: f.u64(14)?,
            memory_free: f.u64(15)?,
            memory: f.u64(16)?,
            encoder: word(17)?,
            offset: f.u64(18)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> (SigningKey, Identity) {
        (SigningKey::generate(), Identity::generate())
    }

    #[test]
    fn a_note_says_nothing_without_the_key_and_has_one_size() {
        let (sign, scope) = keys();
        let ids = (Id::random(), Id::random(), Id::random());
        let write = |o: &Order| {
            Note::write(Kind::Order, ids, 7, &o.encode(), &sign, &scope.recipient()).unwrap()
        };
        let run = Order::default();
        let mut pause = Order {
            mode: Mode::Pause,
            ..Order::default()
        };
        pause.limits.kinds = vec![VIDEO.into(), INDEX.into()];
        let (a, sig) = write(&run);
        let (b, _) = write(&pause);
        // What is encrypted has one size; age adds a few random bytes.
        let inner = |n: &[u8]| {
            let sealed = Note::decode(n).unwrap().sealed;
            crypto::open(&sealed, &[&scope], 1 << 16).unwrap().len()
        };
        assert_eq!(inner(&a), inner(&b));
        assert!(a.len() < NOTE_BYTES);
        assert!(!b.windows(5).any(|w| w == b"pause" || w == b"video"));
        let note = Note::decode(&b).unwrap();
        assert_eq!(
            Order::decode(&note.open(&[&scope]).unwrap()).unwrap(),
            pause
        );
        assert!(note.open(&[&Identity::generate()]).is_err());
        // An order is no report, and nothing in it can be exchanged.
        Note::verify(Kind::Order, &a, &sig, &sign.public()).unwrap();
        Note::verify(Kind::Report, &a, &sig, &sign.public()).unwrap_err();
        Note::verify(Kind::Order, &b, &sig, &sign.public()).unwrap_err();
    }

    #[test]
    fn the_hours_of_a_worker_go_over_midnight() {
        let l = |from, to| Limits {
            from,
            to,
            ..Limits::default()
        };
        assert!(l(0, 0).is_time(700));
        assert!(l(60, 120).is_time(60) && !l(60, 120).is_time(120));
        let night = l(22 * 60, 6 * 60);
        assert!(night.is_time(23 * 60) && night.is_time(0) && !night.is_time(12 * 60));
        assert!(l(0, 1440).check().is_err());
    }

    #[test]
    fn a_report_comes_back_as_it_was() {
        let r = Report {
            order: 9,
            state: "working".into(),
            doing: "video".into(),
            done: [1, 2, 3],
            failed: [0, 1, 0],
            encoder: "NVENC".into(),
            ..Report::default()
        };
        assert_eq!(Report::decode(&r.encode()).unwrap(), r);
    }
}
