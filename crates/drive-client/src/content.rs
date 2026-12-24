//! The fields that a device extracts from the content of a file, so that a
//! search finds a file by what it holds: the words of a document, the title
//! of a song, the camera of a photo. The device that extracts them seals them
//! as a sidecar of the version, a fragment of the index. Every client opens
//! the fragments itself and matches queries in its own memory.

use std::collections::HashMap;
use std::sync::Arc;

use drive_archive::catalog::VersionEntry;
use drive_archive::encoding::{decode, Encoder};
use drive_archive::model::{OpenedSidecar, SidecarContent};
use drive_archive::names::collision_key;
use drive_archive::{ArchiveError, Id};

use crate::media::Recipe;
use crate::session::Session;
use crate::Result;

/// The fields of the content of a file. Its fragment is a sidecar with the
/// role `index` (format section 18.3).
pub const CONTENT_INDEX: Recipe = Recipe {
    id: "content-index",
    version: 1,
    shown_from: 1,
    roles: &[INDEX],
};

pub const INDEX: &str = "index";
pub const FRAGMENT_TYPE: &str = "application/x-drive-index";

/// The most that one fragment holds, in bytes of all its fields.
pub const FRAGMENT_BYTES: usize = 256 << 10;
const MAX_FIELDS: usize = 32;
/// Longer runs of letters are cut into pieces of this many.
const WORD: usize = 100;

/// How the fields of a file are found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extract {
    Text,
    Pdf,
    /// The documents of office programs, which are XML in a ZIP archive.
    Office,
    /// The tags of pictures, songs and videos.
    Tags,
}

impl Extract {
    pub fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Pdf => "pdf",
            Self::Office => "office",
            Self::Tags => "tags",
        }
    }
}

/// How the content of a file is indexed, from its name. Any other file is
/// found by its name alone.
pub fn extract_for(name: &[u8]) -> Option<Extract> {
    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
    match name.rsplit_once('.')?.1 {
        "txt" | "text" | "md" | "markdown" | "rst" | "org" | "tex" | "csv" | "tsv" | "log" => {
            Some(Extract::Text)
        }
        "pdf" => Some(Extract::Pdf),
        "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" => Some(Extract::Office),
        "jpg" | "jpeg" | "png" | "webp" | "tif" | "tiff" | "heic" | "heif" | "avif" | "mp4"
        | "m4v" | "mov" | "mkv" | "webm" | "avi" | "mp3" | "m4a" | "flac" | "ogg" | "opus"
        | "wav" => Some(Extract::Tags),
        _ => None,
    }
}

/// The payload of an `index` sidecar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fragment {
    /// Only the beginning is in it.
    pub cut: bool,
    /// Name and value; the words of a document each stand once.
    pub fields: Vec<(String, String)>,
}

impl Fragment {
    /// Adds a short field, such as a title.
    pub fn tag(&mut self, name: &str, value: &str) {
        let value: String = value
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .filter(|c| !c.is_control())
            .take(500)
            .collect();
        if !value.is_empty() && self.fields.len() < MAX_FIELDS - 1 {
            self.fields.push((name.into(), value));
        }
    }

    /// Adds the words of a document, each of them once.
    pub fn words(&mut self, text: &str) {
        let mut seen = std::collections::HashSet::new();
        let mut out = String::new();
        let used: usize = self.fields.iter().map(|f| f.0.len() + f.1.len()).sum();
        let room = FRAGMENT_BYTES.saturating_sub(used + 1024);
        'text: for word in text.split_whitespace() {
            let word = word.trim_matches(|c: char| !c.is_alphanumeric());
            let mut rest = word;
            while !rest.is_empty() {
                let end = rest.char_indices().nth(WORD).map_or(rest.len(), |(i, _)| i);
                let (piece, after) = rest.split_at(end);
                rest = after;
                if seen.insert(collision_key(piece)) {
                    if out.len() + piece.len() + 1 > room {
                        self.cut = true;
                        break 'text;
                    }
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(piece);
                }
            }
        }
        if !out.is_empty() {
            self.fields.push(("text".into(), out));
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u64(1, self.cut as u64).list(
            2,
            self.fields.iter().map(|(name, value)| {
                let mut f = Encoder::new();
                f.text(1, name).text(2, value);
                f.finish()
            }),
        );
        e.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let odd = || ArchiveError::malformed("the measures of an index fragment");
        if bytes.len() > FRAGMENT_BYTES + 4096 {
            return Err(odd());
        }
        let f = decode(bytes, "index fragment")?;
        f.check_known(&[1, 2])?;
        let cut = match f.u64(1)? {
            0 => false,
            1 => true,
            _ => return Err(odd()),
        };
        let list = f.list(2)?;
        if list.len() > MAX_FIELDS {
            return Err(odd());
        }
        let mut fields = Vec::with_capacity(list.len());
        for item in &list {
            let p = f.nested(item, "index field")?;
            p.check_known(&[1, 2])?;
            fields.push((p.text(1)?.to_string(), p.text(2)?.to_string()));
        }
        Ok(Self { cut, fields })
    }

    pub fn sidecar(&self) -> SidecarContent {
        SidecarContent {
            content_type: FRAGMENT_TYPE.into(),
            width: 0,
            height: 0,
            payload: self.encode(),
        }
    }
}

/// An opened fragment in the memory of a client.
#[derive(Debug)]
pub struct Content {
    /// Who signed it for which version, without the ciphertext: whether it
    /// may be used is asked again at every head.
    from: OpenedSidecar,
    pub cut: bool,
    /// The name of each field, and its value as it is compared.
    fields: Vec<(String, String)>,
}

impl Content {
    /// The first field that holds a term.
    pub fn holds(&self, term: &str) -> Option<&str> {
        let f = self.fields.iter().find(|f| f.1.contains(term));
        f.map(|f| f.0.as_str())
    }
}

/// The fragments that a client opened, by version.
#[derive(Clone, Debug, Default)]
pub struct ContentIndex {
    by_version: HashMap<Id, Arc<Content>>,
}

/// What became of a record that was added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Added {
    New,
    /// A newer one is there already.
    Older,
    /// Its version is not in the vault any more.
    Gone,
    /// It does not pass the check of a derivative.
    Refused,
}

impl ContentIndex {
    pub fn len(&self) -> usize {
        self.by_version.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_version.is_empty()
    }

    /// Opens the record of a fragment and keeps it when it passes the check
    /// that every derivative passes.
    pub fn add(
        &mut self,
        s: &Session,
        versions: &HashMap<Id, VersionEntry>,
        record: &[u8],
    ) -> Added {
        let Ok(mut from) = drive_archive::model::Sidecar::open(record) else {
            return Added::Refused;
        };
        let Some(v) = versions.get(&from.sidecar.source_version) else {
            return Added::Gone;
        };
        if s.check_opened(&from, v).is_err()
            || from.sidecar.role != INDEX
            || from.sidecar.recipe != CONTENT_INDEX.id
            || from.sidecar.provisional
        {
            return Added::Refused;
        }
        let age = |o: &OpenedSidecar| (o.sidecar.recipe_version, o.sidecar.created_at);
        if let Some(have) = self.by_version.get(&v.version_id) {
            if age(&have.from) >= age(&from) && s.check_opened(&have.from, v).is_ok() {
                return Added::Older;
            }
        }
        let Some(f) = s
            .sidecar_content(&from.sidecar)
            .and_then(|c| Fragment::decode(&c.payload))
            .ok()
        else {
            return Added::Refused;
        };
        from.sidecar.secret = Vec::new();
        from.sidecar.key_envelopes = Vec::new();
        let fields = f
            .fields
            .into_iter()
            .map(|(name, value)| (name, collision_key(&value)))
            .collect();
        self.by_version.insert(
            v.version_id,
            Arc::new(Content {
                from,
                cut: f.cut,
                fields,
            }),
        );
        Added::New
    }

    /// The fragment of a version, when its signer may still derive.
    pub fn of(&self, s: &Session, v: &VersionEntry) -> Option<Arc<Content>> {
        let c = self.by_version.get(&v.version_id)?;
        s.check_opened(&c.from, v).is_ok().then(|| c.clone())
    }

    /// Forgets the fragments of versions that are not in the vault.
    pub fn retain(&mut self, versions: &HashMap<Id, VersionEntry>) {
        self.by_version.retain(|id, _| versions.contains_key(id));
    }
}

/// Every version that is still in the vault, by its identifier.
pub fn versions(s: &Session) -> HashMap<Id, VersionEntry> {
    let nodes = s.catalog.nodes.values().filter(|n| !n.purged);
    nodes
        .flat_map(|n| n.versions.iter().filter(|v| !v.purged))
        .map(|v| (v.version_id, v.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fragment_holds_each_word_once_and_has_a_bound() {
        let mut f = Fragment::default();
        f.tag("title", "  A\n title\u{7} ");
        f.words("The (quick) fox, the QUICK fox; don't stop. --- ");
        assert_eq!(f.fields[0], ("title".into(), "A title".into()));
        assert_eq!(f.fields[1].1, "The quick fox don't stop");
        assert_eq!(Fragment::decode(&f.encode()).unwrap(), f);
        let mut big = Fragment::default();
        big.words(&(0..200_000).map(|n| format!("w{n} ")).collect::<String>());
        assert!(big.cut);
        assert!(big.encode().len() < FRAGMENT_BYTES);
        assert_eq!(Fragment::decode(&big.encode()).unwrap(), big);
        // Text without spaces is cut into pieces, on whole characters.
        let mut runs = Fragment::default();
        runs.words(&"語".repeat(250));
        assert_eq!(runs.fields[0].1.chars().count(), 100 + 1 + 50);
    }

    #[test]
    fn odd_fragments_are_refused() {
        let field = |n: usize| Fragment {
            cut: false,
            fields: (0..n).map(|i| (format!("f{i}"), "x".into())).collect(),
        };
        assert!(Fragment::decode(&field(MAX_FIELDS).encode()).is_ok());
        assert!(Fragment::decode(&field(MAX_FIELDS + 1).encode()).is_err());
        assert!(Fragment::decode(&vec![0; FRAGMENT_BYTES * 2]).is_err());
        assert!(Fragment::decode(b"not a fragment").is_err());
    }
}
