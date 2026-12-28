//! A video or a song that the server converts while a person plays it. The client
//! lends the key of that one version, sealed for the converter, and opens
//! what comes back.

use std::result::Result as Std;

use drive_archive::catalog::VersionEntry;
use drive_archive::crypto::{self, Identity, Recipient};
use drive_archive::{ArchiveError, Id};
use drive_client::Session;
use drive_protocol::conversion::{Facts, Grant, PIECE_BYTES, SOUND};
use drive_protocol::{self as wire};

use crate::{Failure, RemoteStore, Result, JSON_LIMIT};

/// What the client keeps of a file that it lent. The key for the answers
/// exists only here.
pub struct Lent {
    vault: Id,
    version: Id,
    /// Only the sound was asked for.
    sound: bool,
    reply: Identity,
    id: String,
}

/// What came for a piece.
pub enum Piece {
    Ready(Vec<u8>),
    /// It is not made yet: ask again.
    Later,
    /// The one before was the last.
    Over,
}

impl Lent {
    /// The request that lends one version of a file, and what opens the
    /// answers to it.
    pub fn new(
        s: &Session,
        v: &VersionEntry,
        converter: &str,
        lines: u64,
    ) -> Result<(Self, wire::StartConversion)> {
        let m = s.archive.version_manifest(v, &s.history)?;
        let reply = Identity::generate();
        let vault = s.state.vault();
        let grant = Grant {
            vault,
            version: v.version_id,
            manifest: m.digest,
            key: s.archive.version_key(m, &s.device_keyring())?,
            reply: reply.recipient(),
            lines,
        };
        let start = wire::StartConversion {
            version_id: v.version_id.hex(),
            grant: grant.seal(&Recipient::parse(converter)?),
        };
        let lent = Self {
            vault,
            version: v.version_id,
            sound: lines == SOUND,
            reply,
            id: String::new(),
        };
        Ok((lent, start))
    }

    /// Takes the answer to the request.
    pub fn began(&mut self, answer: &[u8]) -> Result<Facts> {
        let c: wire::Conversion = serde_json::from_slice(answer)
            .map_err(|_| ArchiveError::malformed("the answer of the converter does not parse"))?;
        // It goes into addresses.
        self.id = Id::parse_hex(&c.conversion_id)?.hex();
        let f = Facts::open(&c.facts, &self.reply)?;
        let edge = 2..=8192;
        if self.sound {
            return match (f.width, f.height, f.rate) {
                (0, 0, 0) => Ok(f),
                _ => Err(ArchiveError::invalid("the measures of the sound")),
            };
        }
        if !edge.contains(&f.width) || !edge.contains(&f.height) || f.rate == 0 {
            return Err(ArchiveError::invalid("the measures of the video"));
        }
        Ok(f)
    }

    pub fn version(&self) -> Id {
        self.version
    }

    pub fn start_path(vault: Id) -> String {
        RemoteStore::path(&format!("/vaults/{vault}/conversions"))
    }

    pub fn path(&self) -> String {
        format!("{}/{}", Self::start_path(self.vault), self.id)
    }

    /// A run starts at a place, in milliseconds. A later run has a higher
    /// number and ends the one before.
    pub fn piece_path(&self, run: u64, piece: u64, at: u64) -> String {
        format!("{}/runs/{run}/pieces/{piece}?at={at}", self.path())
    }

    pub fn open(&self, sealed: &[u8]) -> Result<Vec<u8>> {
        crypto::open(sealed, &[&self.reply], PIECE_BYTES).map(|b| b.to_vec())
    }
}

/// Why the server does not convert, in words for a person.
pub fn why(code: &str) -> Option<&'static str> {
    Some(match code {
        "noConverter" => "This server does not convert videos or songs.",
        "converterBusy" => "The server converts as many files as it can now. Try again later.",
        "conversionFailed" => "The server cannot convert this file.",
        _ => return None,
    })
}

fn told(f: Failure) -> ArchiveError {
    match f.code().and_then(why) {
        Some(w) => ArchiveError::invalid(w),
        None => f.into_error(),
    }
}

impl RemoteStore {
    /// The key of the converter, or nothing where the server has none.
    pub fn converter(&self, vault: Id) -> Result<Option<String>> {
        let ask = || self.send("GET", &Lent::start_path(vault), &[]);
        match self.retrying(ask) {
            Ok::<wire::ConverterInfo, _>(c) => Ok(Some(c.public_key)),
            // An older server knows no such address.
            Err(Failure::Problem(p)) if p.status == 404 => Ok(None),
            Err(e) => Err(told(e)),
        }
    }

    /// Lends one version of a file. A converter that started anew has
    /// another key, so that is asked for once more.
    pub fn lend(&self, s: &Session, v: &VersionEntry, lines: u64) -> Result<(Lent, Facts)> {
        let vault = s.state.vault();
        for last in [false, true] {
            let key = self
                .converter(vault)?
                .ok_or_else(|| ArchiveError::invalid(why("noConverter").expect("known")))?;
            let (mut lent, start) = Lent::new(s, v, &key, lines)?;
            let body = serde_json::to_vec(&start).expect("a request serializes");
            match self.exchange("POST", &Lent::start_path(vault), &body, JSON_LIMIT) {
                Ok(answer) => return lent.began(&answer).map(|f| (lent, f)),
                Err(e) if e.code() == Some("converterRestarted") && !last => {}
                Err(e) => return Err(told(e)),
            }
        }
        unreachable!("the second attempt returns")
    }

    pub fn converted(&self, lent: &Lent, run: u64, piece: u64, at: u64) -> Result<Piece> {
        let path = lent.piece_path(run, piece, at);
        let ask = || -> Std<_, Failure> { self.exchange_whole("GET", &path, &[], PIECE_BYTES) };
        match self.retrying(ask).map_err(told)? {
            (202, _) => Ok(Piece::Later),
            (204, _) => Ok(Piece::Over),
            (_, sealed) => lent.open(&sealed).map(Piece::Ready),
        }
    }

    /// Takes the video back. The converter also forgets it by itself.
    pub fn take_back(&self, lent: &Lent) -> Result<()> {
        self.exchange("DELETE", &lent.path(), &[], JSON_LIMIT)
            .map(|_| ())
            .map_err(told)
    }
}
