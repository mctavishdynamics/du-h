//! What a client and the fetcher of a server say to each other about a file
//! that the server downloads from the web, and what a device keeps about it at
//! the service. The service passes all of it on and can open none of it.
//!
//! Each message is JSON inside age ciphertext. A look and an order are sealed
//! for the key that the fetcher made when it started, what was found for a key
//! of the client, the facts of a file for its version key, and the record for
//! the scope access key of the vault. An order holds public keys only: the
//! fetcher can encrypt a file and open none. The one exception is a ZIP file
//! of the vault that a person lets it unzip: then a look and an order hold the
//! version key of that one version.

use drive_archive::crypto::{self, Identity, Recipient};
use drive_archive::model::{SegmentRef, SegmentSecret};
use drive_archive::{ArchiveError, Digest, Id};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, ArchiveError>;

/// The most that a link takes.
pub const LINK_BYTES: usize = 8 << 10;
/// The most that a sealed look takes.
pub const LOOK_BYTES: usize = 16 << 10;
/// The most that a sealed answer, order or record takes.
pub const SEALED_BYTES: usize = 6 << 20;
/// The most that the sealed facts of one file take: a digest for each window.
pub const FACTS_BYTES: usize = 60 << 20;
/// The plaintext of one segment. The fetcher holds a few in memory for each
/// download.
pub const SEGMENT_BYTES: usize = 8 << 20;
/// The most files that one ZIP file may hold to be unzipped.
pub const MOST_FILES: usize = 5000;

pub fn seal<T: Serialize>(what: &T, to: &Recipient) -> Vec<u8> {
    let plain = Zeroizing::new(serde_json::to_vec(what).expect("a message serializes"));
    crypto::seal(&plain, &[to])
}

pub fn open<T: DeserializeOwned>(sealed: &[u8], keys: &[&Identity], limit: usize) -> Result<T> {
    let plain = crypto::open(sealed, keys, limit)?;
    // What did not parse could name a file, so the reason stays here.
    serde_json::from_slice(&plain)
        .map_err(|_| ArchiveError::malformed("a message about a download does not parse"))
}

/// One version of a file in the vault, with the key that a person lends.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stored {
    pub vault: String,
    pub version: String,
    /// The digest of its manifest.
    pub manifest: String,
    pub key: Zeroizing<String>,
}

/// A question about a link, or about a ZIP file of the vault.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Look {
    pub url: String,
    /// The ZIP file of the vault, in the place of the link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<Stored>,
    /// The public key for the answer.
    pub reply: String,
}

/// Why something cannot be downloaded. The service sees only these words.
pub const REASONS: [(&str, &str); 18] = [
    (
        "badLink",
        "This is not a link to a file on the web. It starts with https:// or http://.",
    ),
    (
        "privateAddress",
        "The server downloads only from public addresses on the web.",
    ),
    (
        "notReached",
        "The website does not answer, or there is none at this address.",
    ),
    ("linkGone", "The website has no file at this link."),
    (
        "linkRefused",
        "The website does not give this file to the server. It may want a sign-in.",
    ),
    (
        "linkFailed",
        "The website answered with an error. Try again later.",
    ),
    (
        "tooManyRedirects",
        "The link leads from one address to another without an end.",
    ),
    (
        "sizeUnknown",
        "The website does not say how large the file is, and it is more than 64 MB.",
    ),
    ("changed", "The file on the website changed meanwhile."),
    (
        "broken",
        "The connection to the website broke, and it does not let the server go on from there.",
    ),
    ("tooShort", "The website ended the file too early."),
    (
        "archiveDamaged",
        "The ZIP file is damaged: a file in it is not what its list says.",
    ),
    ("tooLong", "The download took more than a day."),
    ("storageFailed", "The storage did not take the file."),
    (
        "quotaExceeded",
        "The files need more than the free space of the vault.",
    ),
    (
        "keysChanged",
        "The keys of the vault changed. The download starts again.",
    ),
    (
        "storedUnread",
        "The server could not read the ZIP file in the vault.",
    ),
    ("stopped", "The server stopped the download."),
];

/// The reason in words for a person.
pub fn why(reason: &str) -> &'static str {
    let known = REASONS.iter().find(|(code, _)| *code == reason);
    known.map_or("The download failed.", |(_, text)| text)
}

/// What is at a link.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Found {
    /// One of [`REASONS`] when there is nothing to download.
    pub problem: Option<String>,
    pub url: String,
    pub name: String,
    pub size: u64,
    pub content_type: String,
    /// What the website names this state of the file.
    pub mark: Option<String>,
    /// It is a page and no file, so the link may be another than was meant.
    pub page: bool,
    /// What a ZIP file holds, when the fetcher could read its list.
    pub zip: Option<Listing>,
    /// It is a ZIP file whose list could not be read, and why.
    pub closed: Option<String>,
    /// The file of the vault that was looked into. The client notes it here,
    /// and nobody sends it.
    #[serde(skip)]
    pub source: Option<Source>,
}

/// A ZIP file of the vault that is unzipped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub node: String,
    pub version: String,
}

impl Found {
    /// Notes what a ZIP file holds, unless that is more than one order takes.
    pub fn take_list(&mut self, l: Listing) {
        if l.entries.iter().filter(|e| !e.folder).count() > MOST_FILES {
            self.closed = Some("tooMany".into());
        } else {
            self.zip = Some(l);
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// All entries of the list, also those that are left out.
    pub count: u64,
    pub left_out: LeftOut,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Entry {
    /// Its place in the list of the ZIP file.
    pub index: u64,
    pub path: Vec<String>,
    pub size: u64,
    pub folder: bool,
    pub mtime_ns: i64,
}

/// How many entries are left out, by the reason.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LeftOut {
    pub names: u64,
    pub links: u64,
    pub encrypted: u64,
    pub twice: u64,
    pub packed: u64,
}

impl LeftOut {
    pub fn all(&self) -> u64 {
        self.names + self.links + self.encrypted + self.twice + self.packed
    }
}

/// What the fetcher does.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Order {
    pub url: String,
    /// The ZIP file of the vault, in the place of the link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<Stored>,
    pub size: u64,
    pub mark: Option<String>,
    /// The number of all entries when the files come out of a ZIP file.
    pub unzip: Option<u64>,
    pub segment_bytes: u64,
    pub window_bytes: u64,
    pub files: Vec<OrderFile>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderFile {
    /// The place in the list of the ZIP file.
    pub index: u64,
    pub size: u64,
    /// The public recipient of the version key.
    pub recipient: String,
}

/// The signature of the device where a person agreed that the server reads a
/// ZIP file, for one download. Anyone can seal a record for the vault, so that
/// a record alone never makes a device lend a key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Consent {
    pub device: String,
    pub key: String,
    pub signature: String,
}

/// What a consent signs.
pub fn consent_message(vault: Id, node: Id, version: Id, fetch: Id) -> Vec<u8> {
    let mut all = b"drive-unzip-consent:v1\0".to_vec();
    for id in [vault, node, version, fetch] {
        all.extend_from_slice(&id.0);
    }
    all
}

/// What a device needs to put the files into the vault.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub url: String,
    /// The ZIP file of the vault, in the place of the link. Its key is not
    /// here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent: Option<Consent>,
    /// The access epoch for which the version keys were made.
    pub epoch: u64,
    /// The folder of the vault that the person chose.
    pub folder: String,
    /// The name of the file, or of the folder with the files of a ZIP file.
    pub name: String,
    pub unzip: bool,
    pub folders: Vec<Vec<String>>,
    pub files: Vec<RecordFile>,
    pub left_out: LeftOut,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordFile {
    /// Below the new folder; empty when the download is one file.
    pub path: Vec<String>,
    pub size: u64,
    pub version: String,
    pub key: Zeroizing<String>,
}

/// What the fetcher knows of one file that arrived whole.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    pub segments: Vec<SegmentFacts>,
    pub size: u64,
    pub digest: String,
    #[serde(with = "crate::b64")]
    pub windows: Vec<u8>,
    pub mtime_ns: i64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentFacts {
    pub object: String,
    pub length: u64,
    pub digest: String,
    pub plain_length: u64,
    pub plain_digest: String,
}

impl SegmentFacts {
    pub fn new(r: &SegmentRef, s: &SegmentSecret) -> Self {
        Self {
            object: r.object_id.hex(),
            length: r.ciphertext_length,
            digest: r.ciphertext_digest.hex(),
            plain_length: s.plaintext_length,
            plain_digest: s.plaintext_digest.hex(),
        }
    }

    pub fn parts(&self) -> Result<(SegmentRef, SegmentSecret)> {
        Ok((
            SegmentRef {
                object_id: Id::parse_hex(&self.object)?,
                ciphertext_length: self.length,
                ciphertext_digest: Digest::parse_hex(&self.digest)?,
            },
            SegmentSecret {
                plaintext_length: self.plain_length,
                plaintext_digest: Digest::parse_hex(&self.plain_digest)?,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_one_it_is_for_opens_a_message() {
        let (fetcher, other) = (Identity::generate(), Identity::generate());
        let look = Look {
            url: "https://example.org/a.zip".into(),
            stored: None,
            reply: other.recipient().text(),
        };
        let sealed = seal(&look, &fetcher.recipient());
        let back: Look = open(&sealed, &[&fetcher], LOOK_BYTES).unwrap();
        assert_eq!(back.url, look.url);
        assert!(open::<Look>(&sealed, &[&other], LOOK_BYTES).is_err());
        assert!(!String::from_utf8_lossy(&sealed).contains("example"));
    }

    #[test]
    fn a_reason_has_words_also_when_it_is_new() {
        assert!(why("linkGone").contains("no file"));
        assert_eq!(why("somethingNew"), "The download failed.");
    }
}
