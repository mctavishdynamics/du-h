//! The recovery kit: one UTF-8 text file with a readable header and an
//! armoured key block.

use age::secrecy::SecretString;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use zeroize::Zeroizing;

use crate::crypto::{self, Identity};
use crate::encoding::{decode, Encoder};
use crate::error::{ArchiveError, Result};
use crate::{Digest, Id};

pub const KIT_FORMAT: u64 = 1;
pub const BEGIN: &str = "-----BEGIN DRIVE RECOVERY KEY-----";
pub const END: &str = "-----END DRIVE RECOVERY KEY-----";
const CHECKSUM_BYTES: usize = 16;
const PLAIN: u8 = 0;
const PASSPHRASE: u8 = 1;

/// The contents of a recovery kit.
pub struct Kit {
    pub vault_id: Id,
    pub trust_anchor: [u8; 32],
    pub recovery_epoch: u64,
    pub recovery_identity: Identity,
    pub archive_formats: Vec<u64>,
    pub location_hints: Vec<String>,
    pub created_at: u64,
    /// The bootstrap record of the vault, so that the loss of that one
    /// object does not cost the vault. Older kits have none.
    pub bootstrap: Option<Vec<u8>>,
}

/// What a kit file shows before its key block is opened.
pub enum KitFile {
    Open(Kit),
    /// The key block is protected with a passphrase.
    Protected(Vec<u8>),
}

/// Where a hint says that the archive is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Location {
    /// `s3://bucket/prefix`, or a folder.
    pub source: String,
    pub endpoint: Option<String>,
    pub region: Option<String>,
}

impl Location {
    /// The hint of an S3 bucket.
    pub fn s3(bucket: &str, prefix: &str, endpoint: &str, region: &str) -> String {
        let root = format!("s3://{bucket}/{}", prefix.trim_matches('/'));
        format!(
            "{} at {}, region {region}",
            root.trim_end_matches('/'),
            endpoint.trim_end_matches('/')
        )
    }

    pub fn parse(hint: &str) -> Self {
        let mut out = Self {
            source: hint.to_string(),
            ..Self::default()
        };
        if !hint.starts_with("s3://") {
            return out;
        }
        if let Some((source, rest)) = hint.rsplit_once(" at ") {
            out.source = source.to_string();
            match rest.rsplit_once(", region ") {
                Some((e, r)) => {
                    out.endpoint = Some(e.to_string());
                    out.region = Some(r.to_string());
                }
                None => out.endpoint = Some(rest.to_string()),
            }
        }
        out
    }

    /// The options that read this location, or `None` when they are not
    /// plain words for a shell.
    fn options(&self) -> Option<String> {
        let word = |s: &String| {
            s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":/._-".contains(&b))
        };
        let words = [
            Some(&self.source),
            self.endpoint.as_ref(),
            self.region.as_ref(),
        ];
        if !self.source.starts_with("s3://") || !words.into_iter().flatten().all(word) {
            return None;
        }
        let mut out = format!("--source {}", self.source);
        if let Some(e) = &self.endpoint {
            out.push_str(&format!(" --endpoint {e}"));
        }
        if let Some(r) = &self.region {
            out.push_str(&format!(" --region {r}"));
        }
        Some(out)
    }
}

/// A hint as one line of the readable header. The hints come from a
/// service, and must not end the header or look like the key block.
fn header_line(hint: &str) -> String {
    let mut out = String::new();
    for c in hint.chars().take(500) {
        if c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    out.replace("-----", "- - -")
}

impl Kit {
    fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut e = Encoder::new();
        e.u64(1, KIT_FORMAT)
            .bytes(2, &self.vault_id.0)
            .bytes(3, &self.trust_anchor)
            .u64(4, self.recovery_epoch)
            .bytes(5, &self.recovery_identity.secret_bytes())
            .list(6, self.archive_formats.iter().map(|v| v.to_be_bytes()))
            .list(7, self.location_hints.iter().map(|h| h.as_bytes()))
            .u64(8, self.created_at);
        // Not critical: readers of older versions ignore it.
        if let Some(record) = &self.bootstrap {
            e.optional_field(9, record);
        }
        Zeroizing::new(e.finish())
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let f = decode(bytes, "recovery kit")?;
        let format = f.u64(1)?;
        if format != KIT_FORMAT {
            return Err(ArchiveError::unsupported(format!(
                "kit format {format}; this reader reads kit format {KIT_FORMAT}"
            )));
        }
        f.check_known(&[1, 2, 3, 4, 5, 6, 7, 8, 9])?;
        let identity = std::str::from_utf8(f.bytes(5)?)
            .map_err(|_| ArchiveError::malformed("kit identity is not text"))?;
        let archive_formats = f
            .list(6)?
            .iter()
            .map(|item| {
                let a: [u8; 8] = (*item)
                    .try_into()
                    .map_err(|_| ArchiveError::malformed("kit format entry is not 8 bytes"))?;
                Ok(u64::from_be_bytes(a))
            })
            .collect::<Result<Vec<_>>>()?;
        let location_hints = f
            .list(7)?
            .iter()
            .map(|item| {
                String::from_utf8(item.to_vec())
                    .map_err(|_| ArchiveError::malformed("kit hint is not UTF-8"))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            vault_id: f.id(2)?,
            trust_anchor: f.key32(3)?,
            recovery_epoch: f.u64(4)?,
            recovery_identity: Identity::parse(identity)?,
            archive_formats,
            location_hints,
            created_at: f.u64(8)?,
            bootstrap: f.get(9).map(<[u8]>::to_vec),
        })
    }

    /// Renders the kit file. With a passphrase, the key block is encrypted
    /// with the passphrase encryption of age. The header is never encrypted.
    pub fn render(&self, passphrase: Option<SecretString>, work_factor: Option<u8>) -> String {
        let body = self.encode();
        let mut block = Zeroizing::new(Vec::new());
        match passphrase {
            None => {
                block.push(PLAIN);
                block.extend_from_slice(&body);
            }
            Some(p) => {
                block.push(PASSPHRASE);
                block.extend_from_slice(&crypto::seal_passphrase(&body, p, work_factor));
            }
        }
        let checksum = Digest::of(&block);
        block.extend_from_slice(&checksum.0[..CHECKSUM_BYTES]);
        let encoded = Zeroizing::new(STANDARD.encode(&block[..]));
        let protection = if block[0] == PASSPHRASE {
            "passphrase (kept apart from this file)"
        } else {
            "none"
        };
        let created = format_date(self.created_at);
        let mut out = String::new();
        out.push_str("DRIVE RECOVERY KIT\n");
        out.push_str("==================\n\n");
        out.push_str("This file is the recovery key of one vault of the drive, an end-to-end\n");
        out.push_str(
            "encrypted drive. Keep it offline and keep two copies in separate places.\n\n",
        );
        out.push_str(&format!("Vault:        {}\n", self.vault_id.hex()));
        out.push_str(&format!("Created:      {created}\n"));
        out.push_str(&format!("Kit format:   {KIT_FORMAT}\n"));
        out.push_str(&format!("Recovery epoch: {}\n", self.recovery_epoch));
        out.push_str(&format!(
            "Archive formats: {}\n",
            self.archive_formats
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
        out.push_str(&format!("Protection:   {protection}\n\n"));
        out.push_str("Where the files are, as of the date above. They can move later.\n");
        for hint in &self.location_hints {
            out.push_str(&format!("  {}\n", header_line(hint)));
        }
        if self.location_hints.is_empty() {
            out.push_str("  not known\n");
        }
        out.push('\n');
        out.push_str("Whoever holds this file and read access to the archive can read every\n");
        out.push_str("file of this vault. Without this file and without an enrolled device, the\n");
        out.push_str("files cannot be recovered by anyone, operator and support included.\n\n");
        out.push_str(
            "To restore, run the open-source recovery reader drive-recover. Its download\n",
        );
        out.push_str("holds the guide RESTORE.md, which explains each step.\n");
        let bucket = self
            .location_hints
            .iter()
            .find_map(|h| Location::parse(h).options());
        if let Some(from) = bucket {
            out.push_str("From the bucket, with read-only keys of it:\n");
            out.push_str(&format!(
                "  drive-recover restore {from} --key-file <this file> --output <folder>\n"
            ));
        }
        out.push_str("From a copy of the archive on a disk:\n");
        out.push_str("  drive-recover restore --source <archive copy> --key-file <this file> --output <folder>\n\n");
        out.push_str(BEGIN);
        out.push('\n');
        for chunk in encoded.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(chunk).expect("base64 is ASCII"));
            out.push('\n');
        }
        out.push_str(END);
        out.push('\n');
        out
    }

    /// Parses a kit file. A protected key block needs [`KitFile::unlock`].
    pub fn parse(text: &str) -> Result<KitFile> {
        let start = text.find(BEGIN).ok_or_else(|| {
            ArchiveError::malformed("the kit file has no key block; is this a recovery kit?")
        })?;
        let rest = &text[start + BEGIN.len()..];
        let end = rest.find(END).ok_or_else(|| {
            ArchiveError::malformed("the kit key block has no end line; the file is cut")
        })?;
        let armoured: String = rest[..end].chars().filter(|c| !c.is_whitespace()).collect();
        let block = Zeroizing::new(STANDARD.decode(armoured.as_bytes()).map_err(|_| {
            ArchiveError::malformed(
                "the kit key block is damaged or mistyped: it is not valid base64",
            )
        })?);
        if block.len() < 1 + CHECKSUM_BYTES {
            return Err(ArchiveError::malformed(
                "the kit key block is too short; it is damaged or mistyped",
            ));
        }
        let (content, checksum) = block.split_at(block.len() - CHECKSUM_BYTES);
        if Digest::of(content).0[..CHECKSUM_BYTES] != *checksum {
            return Err(ArchiveError::malformed(
                "the kit key block checksum does not match; it is damaged or mistyped",
            ));
        }
        match content[0] {
            PLAIN => Ok(KitFile::Open(Self::decode(&content[1..])?)),
            PASSPHRASE => Ok(KitFile::Protected(content[1..].to_vec())),
            other => Err(ArchiveError::unsupported(format!(
                "kit protection {other} is not known"
            ))),
        }
    }
}

impl KitFile {
    pub fn unlock(self, passphrase: SecretString) -> Result<Kit> {
        match self {
            KitFile::Open(kit) => Ok(kit),
            KitFile::Protected(ciphertext) => {
                let plain = crypto::open_passphrase(&ciphertext, passphrase, 1 << 16)?;
                Kit::decode(&plain)
            }
        }
    }
}

/// Formats Unix seconds as a UTC date, YYYY-MM-DD.
pub fn format_date(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Formats Unix seconds as a UTC time.
pub fn format_time(unix: u64) -> String {
    let secs = unix % 86_400;
    format!(
        "{} {:02}:{:02}:{:02} UTC",
        format_date(unix),
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kit() -> Kit {
        Kit {
            vault_id: Id([1; 16]),
            trust_anchor: [2; 32],
            recovery_epoch: 1,
            recovery_identity: Identity::generate(),
            archive_formats: vec![1],
            location_hints: vec!["/srv/archive".into()],
            created_at: 1_766_275_200,
            bootstrap: Some(vec![7; 300]),
        }
    }

    #[test]
    fn round_trip_and_damage() {
        let k = kit();
        let text = k.render(None, None);
        assert!(text.contains("2025-12-21"));
        let KitFile::Open(parsed) = Kit::parse(&text).unwrap() else {
            panic!()
        };
        assert_eq!(parsed.vault_id, k.vault_id);
        assert_eq!(
            parsed.recovery_identity.recipient(),
            k.recovery_identity.recipient()
        );
        // Mistype one character of the key block.
        let at = text.find(BEGIN).unwrap() + BEGIN.len() + 10;
        let mut bytes = text.into_bytes();
        bytes[at] = if bytes[at] == b'A' { b'B' } else { b'A' };
        let err = Kit::parse(std::str::from_utf8(&bytes).unwrap())
            .err()
            .unwrap();
        assert!(err.message.contains("damaged or mistyped"));
    }

    #[test]
    fn the_header_says_where_the_files_are() {
        let mut k = kit();
        let hint = Location::s3("photos", "vault/", "https://s3.example.com/", "eu-1");
        assert_eq!(
            hint,
            "s3://photos/vault at https://s3.example.com, region eu-1"
        );
        let hostile = format!("/x\n{BEGIN}\nAAAA");
        k.location_hints = vec!["/srv/archive".into(), hint.clone(), hostile.clone()];
        for pass in [None, Some(SecretString::from("p".to_string()))] {
            let protected = pass.is_some();
            let text = k.render(pass, Some(2));
            let header = &text[..text.find(BEGIN).unwrap()];
            assert!(header.contains("Where the files are"));
            assert!(header.contains("  /srv/archive\n"));
            assert!(header.contains(&hint));
            assert!(header.contains(
                "--source s3://photos/vault --endpoint https://s3.example.com --region eu-1 "
            ));
            match Kit::parse(&text).unwrap() {
                KitFile::Open(o) => assert_eq!(o.location_hints[2], hostile),
                KitFile::Protected(_) => assert!(protected),
            }
        }
        // No hint puts words of its own into the command.
        for hint in [
            "s3://b/p; rm -rf ~ at https://e, region r",
            "s3://b/p --endpoint http://other at https://e, region r",
            "s3://b/p at https://e, region r --output /",
        ] {
            k.location_hints = vec![hint.into()];
            assert!(!k.render(None, None).contains("restore --source s3://"));
        }
        assert_eq!(Location::parse("s3://b/p").source, "s3://b/p");
        assert_eq!(Location::parse("/a at b").source, "/a at b");
    }

    #[test]
    fn passphrase() {
        let k = kit();
        let text = k.render(
            Some(SecretString::from("correct horse".to_string())),
            Some(2),
        );
        let file = Kit::parse(&text).unwrap();
        assert!(matches!(file, KitFile::Protected(_)));
        assert!(Kit::parse(&text)
            .unwrap()
            .unlock(SecretString::from("wrong".to_string()))
            .is_err());
        let opened = file
            .unlock(SecretString::from("correct horse".to_string()))
            .unwrap();
        assert_eq!(opened.trust_anchor, k.trust_anchor);
    }
}
